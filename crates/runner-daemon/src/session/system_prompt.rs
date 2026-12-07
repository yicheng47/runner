use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

const DIRECTORY: &str = "session-prompts";

pub(crate) fn directory(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(DIRECTORY)
}

pub(crate) fn path_for_generation(
    app_data_dir: &Path,
    session_id: &str,
    generation: &str,
) -> PathBuf {
    directory(app_data_dir).join(format!("{session_id}-{generation}.md"))
}

pub(crate) fn write_generation(
    app_data_dir: &Path,
    session_id: &str,
    generation: &str,
    body: &str,
) -> Result<PathBuf> {
    let dir = directory(app_data_dir);
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    let mut tmp = tempfile::Builder::new()
        .prefix(".tmp-")
        .suffix(".md")
        .tempfile_in(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(body.as_bytes())?;
    tmp.flush()?;
    let target = path_for_generation(app_data_dir, session_id, generation);
    let mut attempts = 0;
    loop {
        match tmp.persist(&target) {
            Ok(_) => break,
            Err(error) => {
                if cfg!(windows) && attempts < 4 {
                    tmp = error.file;
                    attempts += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                } else {
                    return Err(Error::Io(error.error));
                }
            }
        }
    }
    Ok(target)
}

pub(crate) fn remove_path(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log::warn!("remove session prompt {}: {error}", path.display());
        }
    }
}

/// Remove any owned prompt files for `session_id` (both current generation-scoped
/// `<session-id>-<generation>.md` and legacy `<session-id>.md`) without touching
/// any other session's files. Call only after the session has no live child process.
pub(crate) fn remove_for_session(app_data_dir: &Path, session_id: &str) {
    let dir = directory(app_data_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            log::warn!("scan session prompts {}: {error}", dir.display());
            return;
        }
    };
    let exact_legacy = format!("{session_id}.md");
    let gen_prefix = format!("{session_id}-");
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_owned_generation = name
            .strip_prefix(&gen_prefix)
            .and_then(|rest| rest.strip_suffix(".md"))
            .is_some_and(|generation| ulid::Ulid::from_string(generation).is_ok());
        if name == exact_legacy || is_owned_generation {
            remove_path(&entry.path());
        }
    }
}

fn is_runner_id(value: &str) -> bool {
    ulid::Ulid::from_string(value).is_ok() || uuid::Uuid::parse_str(value).is_ok()
}

fn is_owned_artifact_name(name: &str) -> bool {
    if let Some(rest) = name
        .strip_prefix(".tmp-")
        .and_then(|rest| rest.strip_suffix(".md"))
    {
        return !rest.is_empty();
    }
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    if is_runner_id(stem) {
        return true;
    }
    stem.rsplit_once('-')
        .is_some_and(|(session_id, generation)| {
            is_runner_id(session_id) && ulid::Ulid::from_string(generation).is_ok()
        })
}

pub(crate) fn clear_orphans(app_data_dir: &Path, live_paths: &HashSet<PathBuf>) -> Result<()> {
    let dir = directory(app_data_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        if live_paths.contains(&path) {
            continue;
        }
        let name = entry.file_name();
        if name.to_str().is_some_and(is_owned_artifact_name) {
            if let Err(error) = fs::remove_file(&path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(error.into());
                }
            }
        }
    }
    Ok(())
}

/// Owned generation-scoped session prompt file. Automatically unlinks ONLY its
/// own generation file on drop unless ownership is transferred to a live handle,
/// pending spawn, retained late handle, or forwarder thread.
#[derive(Debug)]
pub(crate) struct PromptArtifact {
    path: Option<PathBuf>,
}

impl PromptArtifact {
    pub(crate) fn write(app_data_dir: &Path, session_id: &str, body: &str) -> Result<Self> {
        let generation = ulid::Ulid::new().to_string();
        Self::write_generation(app_data_dir, session_id, &generation, body)
    }

    pub(crate) fn write_generation(
        app_data_dir: &Path,
        session_id: &str,
        generation: &str,
        body: &str,
    ) -> Result<Self> {
        let path = write_generation(app_data_dir, session_id, generation, body)?;
        Ok(Self { path: Some(path) })
    }

    pub(crate) fn path(&self) -> &Path {
        self.path
            .as_deref()
            .expect("active prompt artifact always holds a path")
    }
}

impl Drop for PromptArtifact {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            remove_path(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_prompt_files_are_atomic_private_and_isolated() {
        let app_data = tempfile::tempdir().unwrap();
        let sess_one = ulid::Ulid::new().to_string();
        let sess_two = ulid::Ulid::new().to_string();
        let sess_legacy = ulid::Ulid::new().to_string();
        let gen1 = ulid::Ulid::new().to_string();
        let gen2 = ulid::Ulid::new().to_string();
        let first =
            PromptArtifact::write_generation(app_data.path(), &sess_one, &gen1, "v1").unwrap();
        let second =
            PromptArtifact::write_generation(app_data.path(), &sess_one, &gen2, "v2").unwrap();
        let first_path = first.path().to_path_buf();
        let second_path = second.path().to_path_buf();
        assert_ne!(first_path, second_path);
        assert_eq!(fs::read_to_string(&first_path).unwrap(), "v1");
        assert_eq!(fs::read_to_string(&second_path).unwrap(), "v2");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "prompt file must be user-only 0600");
        }

        // Dropping generation 1 must never touch generation 2.
        drop(first);
        assert!(!first_path.exists());
        assert!(second_path.exists());
        assert_eq!(fs::read_to_string(&second_path).unwrap(), "v2");

        // Startup orphan sweep keeps live paths and preserves unowned markdown and other user files.
        let orphan_gen = write_generation(app_data.path(), &sess_two, &gen1, "orphan").unwrap();
        let orphan_legacy = directory(app_data.path()).join(format!("{sess_legacy}.md"));
        fs::write(&orphan_legacy, "legacy").unwrap();
        let leftover_tmp = directory(app_data.path()).join(".tmp-crash.md");
        fs::write(&leftover_tmp, "partial").unwrap();
        let unrelated_txt = directory(app_data.path()).join("notes.txt");
        fs::write(&unrelated_txt, "keep me").unwrap();
        let unrelated_md = directory(app_data.path()).join("notes.md");
        fs::write(&unrelated_md, "user notes").unwrap();
        let unrelated_hyphen_md = directory(app_data.path()).join("arbitrary-name.md");
        fs::write(&unrelated_hyphen_md, "keep markdown").unwrap();

        let live = HashSet::from([second_path.clone()]);
        clear_orphans(app_data.path(), &live).unwrap();
        assert!(second_path.exists());
        assert!(!orphan_gen.exists());
        assert!(!orphan_legacy.exists());
        assert!(!leftover_tmp.exists());
        assert!(unrelated_txt.exists());
        assert!(unrelated_md.exists(), "notes.md must not be swept");
        assert!(
            unrelated_hyphen_md.exists(),
            "arbitrary-name.md must not be swept"
        );

        drop(second);
        assert!(!second_path.exists());
    }

    #[test]
    fn remove_for_session_removes_only_matching_session_files() {
        let app_data = tempfile::tempdir().unwrap();
        let sess_a = ulid::Ulid::new().to_string();
        let sess_ab = format!("{sess_a}B");
        let gen1 = ulid::Ulid::new().to_string();
        let gen2 = ulid::Ulid::new().to_string();
        let a1 = write_generation(app_data.path(), &sess_a, &gen1, "a1").unwrap();
        let a2 = write_generation(app_data.path(), &sess_a, &gen2, "a2").unwrap();
        let a_legacy = directory(app_data.path()).join(format!("{sess_a}.md"));
        fs::write(&a_legacy, "legacy").unwrap();
        let a_notes = directory(app_data.path()).join(format!("{sess_a}-notes.md"));
        fs::write(&a_notes, "keep user notes").unwrap();
        let b1 = write_generation(app_data.path(), &sess_ab, &gen1, "b1").unwrap();

        remove_for_session(app_data.path(), &sess_a);
        assert!(!a1.exists());
        assert!(!a2.exists());
        assert!(!a_legacy.exists());
        assert!(
            a_notes.exists(),
            "unowned `<session-id>-notes.md` must never be removed"
        );
        assert!(b1.exists(), "prefix-similar session id must stay untouched");
    }
}
