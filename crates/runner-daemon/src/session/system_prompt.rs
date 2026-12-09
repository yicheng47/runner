use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

const DIRECTORY: &str = "session-prompts";

pub(crate) fn path(app_data_dir: &Path, session_id: &str, generation: &str) -> PathBuf {
    app_data_dir
        .join(DIRECTORY)
        .join(format!("{session_id}-{generation}.md"))
}

/// Owned generation-scoped prompt file. Removes its file on drop unless ownership
/// is transferred out via [`PromptFile::into_path`].
#[derive(Debug)]
pub(crate) struct PromptFile(Option<PathBuf>);

impl PromptFile {
    pub(crate) fn path(&self) -> Option<&Path> {
        self.0.as_deref()
    }

    pub(crate) fn into_path(mut self) -> Option<PathBuf> {
        self.0.take()
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            remove_file(&path);
        }
    }
}

pub(crate) fn write(app_data_dir: &Path, session_id: &str, body: &str) -> Result<PromptFile> {
    let generation = ulid::Ulid::new().to_string();
    let dest = path(app_data_dir, session_id, &generation);
    let directory = dest.parent().expect("session prompt path has a parent");
    fs::create_dir_all(directory)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".prompt-")
        .tempfile_in(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(body.as_bytes())?;
    tmp.flush()?;
    tmp.persist(&dest).map_err(|error| Error::Io(error.error))?;
    Ok(PromptFile(Some(dest)))
}

pub(crate) fn remove_file(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log::warn!("remove session prompt {}: {error}", path.display());
        }
    }
}

pub(crate) fn clear_leftovers(app_data_dir: &Path) -> Result<()> {
    let directory = app_data_dir.join(DIRECTORY);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_files_are_generation_scoped_atomic_private_and_swept() {
        let app_data = tempfile::tempdir().unwrap();
        let first = write(app_data.path(), "one", "persona-v1").unwrap();
        let first_path = first.path().unwrap().to_path_buf();
        assert_eq!(fs::read_to_string(&first_path).unwrap(), "persona-v1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let second = write(app_data.path(), "one", "persona-v2").unwrap();
        let second_path = second.path().unwrap().to_path_buf();
        assert_ne!(first_path, second_path);
        assert_eq!(fs::read_to_string(&second_path).unwrap(), "persona-v2");

        // Dropping generation 1 never removes generation 2 for the same session.
        drop(first);
        assert!(!first_path.exists());
        assert!(second_path.exists());
        assert_eq!(fs::read_to_string(&second_path).unwrap(), "persona-v2");

        let orphaned_a = second.into_path().unwrap();
        let orphaned_b = write(app_data.path(), "two", "worker")
            .unwrap()
            .into_path()
            .unwrap();
        clear_leftovers(app_data.path()).unwrap();
        assert!(!orphaned_a.exists());
        assert!(!orphaned_b.exists());
    }
}
