use super::*;

fn read_symlink_target_bytes(abs_path: &Path, meta: &std::fs::Metadata) -> Result<Option<Vec<u8>>> {
    read_symlink_target_bytes_with(abs_path, meta, crate::wsl::read_wsl_symlink_target)
}

fn read_symlink_target_bytes_with(
    abs_path: &Path,
    meta: &std::fs::Metadata,
    wsl_fallback: impl FnOnce(&Path, &std::fs::Metadata) -> Result<Option<Vec<u8>>>,
) -> Result<Option<Vec<u8>>> {
    read_symlink_target_bytes_with_readers(
        meta.file_type().is_symlink(),
        || {
            std::fs::read_link(abs_path)
                .map(|target| target.as_os_str().as_encoded_bytes().to_vec())
                .map_err(|error| Error::msg(format!("{}: {error}", abs_path.display())))
        },
        || wsl_fallback(abs_path, meta),
    )
}

fn read_symlink_target_bytes_with_readers(
    is_native_symlink: bool,
    native_read_link: impl FnOnce() -> Result<Vec<u8>>,
    wsl_lx_read_link: impl FnOnce() -> Result<Option<Vec<u8>>>,
) -> Result<Option<Vec<u8>>> {
    // Route confirmed WSL `IO_REPARSE_TAG_LX_SYMLINK` targets BEFORE native
    // `std::fs::read_link`: on Windows rustc 1.100+, `file_type().is_symlink()`
    // is `true` for `0xA000001D` (name-surrogate bit set), yet `std::fs::read_link`
    // fails over P9NP. Non-reparse and non-WSL paths return `Ok(None)` immediately.
    if let Some(target_bytes) = wsl_lx_read_link()? {
        return Ok(Some(target_bytes));
    }
    if is_native_symlink {
        return native_read_link().map(Some);
    }
    Ok(None)
}

fn working_raw_for_symlink_bytes(bytes: Vec<u8>) -> WorkingRawInfo {
    WorkingRawInfo {
        mode: "120000",
        symlink_blob_id: Some(git_blob_hash(&bytes)),
        binary: is_binary_bytes(&bytes),
        added_lines: count_lines(&bytes),
        symlink_target_bytes: Some(bytes),
    }
}

pub(super) fn working_path_size(abs_path: &Path) -> Result<u64> {
    working_path_size_with(abs_path, crate::wsl::read_wsl_symlink_target)
}

fn working_path_size_with(
    abs_path: &Path,
    wsl_fallback: impl FnOnce(&Path, &std::fs::Metadata) -> Result<Option<Vec<u8>>>,
) -> Result<u64> {
    let meta = std::fs::symlink_metadata(abs_path)
        .map_err(|error| Error::msg(format!("{}: {error}", abs_path.display())))?;
    if let Some(target_bytes) = read_symlink_target_bytes_with(abs_path, &meta, wsl_fallback)? {
        Ok(target_bytes.len() as u64)
    } else {
        Ok(meta.len())
    }
}

pub(super) fn read_working_bytes(abs_path: &Path) -> Result<Vec<u8>> {
    read_working_bytes_with(abs_path, crate::wsl::read_wsl_symlink_target)
}

fn read_working_bytes_with(
    abs_path: &Path,
    wsl_fallback: impl FnOnce(&Path, &std::fs::Metadata) -> Result<Option<Vec<u8>>>,
) -> Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(abs_path)
        .map_err(|error| Error::msg(format!("{}: {error}", abs_path.display())))?;
    if let Some(target_bytes) = read_symlink_target_bytes_with(abs_path, &meta, wsl_fallback)? {
        return Ok(target_bytes);
    }
    let file = std::fs::File::open(abs_path)
        .map_err(|error| Error::msg(format!("{}: {error}", abs_path.display())))?;
    let mut bytes = Vec::with_capacity((meta.len().min(MAX_READ_BYTES)) as usize);
    let read = file
        .take(MAX_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::msg(format!("{}: {error}", abs_path.display())))?;
    if read as u64 > MAX_READ_BYTES {
        return Err(Error::msg(format!(
            "{} grew past 10 MB while reading",
            abs_path.display()
        )));
    }
    Ok(bytes)
}

pub(super) fn is_binary_bytes(bytes: &[u8]) -> bool {
    let sniff = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    sniff.contains(&0)
}

pub(super) fn hunks_for_added_text(bytes: &[u8]) -> Vec<DiffHunk> {
    let lines = count_lines(bytes);
    if lines == 0 {
        return Vec::new();
    }
    let count = u32::try_from(lines).unwrap_or(u32::MAX);
    let header = if count == 1 {
        "@@ -0,0 +1 @@".to_owned()
    } else {
        format!("@@ -0,0 +1,{count} @@")
    };
    vec![DiffHunk {
        header,
        old_start: 0,
        old_lines: 0,
        new_start: 1,
        new_lines: count,
        ops: vec![DiffOp::Added { count }],
    }]
}

pub(crate) fn count_lines(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count() as u64;
    if bytes.last() == Some(&b'\n') {
        newlines
    } else {
        newlines + 1
    }
}

pub(super) struct WorkingRawInfo {
    pub(super) mode: &'static str,
    pub(super) symlink_blob_id: Option<String>,
    pub(super) symlink_target_bytes: Option<Vec<u8>>,
    pub(super) binary: bool,
    pub(super) added_lines: u64,
}

pub(super) struct WorkingMetaInfo {
    pub(super) mode: &'static str,
    pub(super) symlink: Option<(String, Vec<u8>)>,
}

pub(super) fn inspect_working_meta(abs_path: &Path) -> Option<WorkingMetaInfo> {
    inspect_working_meta_with(abs_path, crate::wsl::read_wsl_symlink_target)
}

fn inspect_working_meta_with(
    abs_path: &Path,
    wsl_fallback: impl FnOnce(&Path, &std::fs::Metadata) -> Result<Option<Vec<u8>>>,
) -> Option<WorkingMetaInfo> {
    let meta = std::fs::symlink_metadata(abs_path).ok()?;
    if let Some(bytes) = read_symlink_target_bytes_with(abs_path, &meta, wsl_fallback).ok()? {
        let oid = git_blob_hash(&bytes);
        return Some(WorkingMetaInfo {
            mode: "120000",
            symlink: Some((oid, bytes)),
        });
    }
    if meta.is_file() {
        return Some(WorkingMetaInfo {
            mode: file_mode_for_meta(&meta),
            symlink: None,
        });
    }
    None
}

pub(super) fn inspect_working_raw(abs_path: &Path) -> Option<WorkingRawInfo> {
    inspect_working_raw_with(abs_path, crate::wsl::read_wsl_symlink_target)
}

fn inspect_working_raw_with(
    abs_path: &Path,
    wsl_fallback: impl FnOnce(&Path, &std::fs::Metadata) -> Result<Option<Vec<u8>>>,
) -> Option<WorkingRawInfo> {
    let meta = std::fs::symlink_metadata(abs_path).ok()?;
    if let Some(bytes) = read_symlink_target_bytes_with(abs_path, &meta, wsl_fallback).ok()? {
        return Some(working_raw_for_symlink_bytes(bytes));
    }
    if !meta.is_file() {
        return None;
    }
    let mode = file_mode_for_meta(&meta);
    let mut file = std::fs::File::open(abs_path).ok()?;
    let mut total_bytes: u64 = 0;
    let mut sniff_left = BINARY_SNIFF_BYTES;
    let mut binary = false;
    let mut newlines: u64 = 0;
    let mut last_byte = None;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        total_bytes += n as u64;
        if sniff_left > 0 {
            let take = n.min(sniff_left);
            if chunk[..take].contains(&0) {
                binary = true;
            }
            sniff_left -= take;
        }
        if !binary {
            newlines += chunk.iter().filter(|&&b| b == b'\n').count() as u64;
        }
        last_byte = Some(chunk[n - 1]);
    }

    let added_lines = if binary || total_bytes == 0 {
        0
    } else if last_byte == Some(b'\n') {
        newlines
    } else {
        newlines + 1
    };

    Some(WorkingRawInfo {
        mode,
        symlink_blob_id: None,
        symlink_target_bytes: None,
        binary,
        added_lines,
    })
}

pub(super) fn hash_working_files_with_git(
    git: &Git,
    top: &Path,
    paths: &[String],
    no_filters: bool,
) -> Result<HashMap<String, String>> {
    let mut hashes = HashMap::with_capacity(paths.len());
    if paths.is_empty() {
        return Ok(hashes);
    }

    let mut plain = Vec::new();
    let mut special = Vec::new();
    let mut seen = HashSet::with_capacity(paths.len());
    for path in paths {
        if !seen.insert(path.as_str()) {
            continue;
        }
        if path.contains(['\n', '\r', '"', '\\']) {
            special.push(path.as_str());
        } else {
            plain.push(path.as_str());
        }
    }

    if !plain.is_empty() {
        if let Some(batch) = hash_working_paths_batch(git, top, &plain, no_filters)? {
            hashes.extend(batch);
        } else {
            for path in plain {
                if let Some(oid) = hash_single_working_path(git, top, path, no_filters)? {
                    hashes.insert(path.to_owned(), oid);
                }
            }
        }
    }

    for path in special {
        if let Some(oid) = hash_single_working_path(git, top, path, no_filters)? {
            hashes.insert(path.to_owned(), oid);
        }
    }

    Ok(hashes)
}

fn hash_working_paths_batch(
    git: &Git,
    top: &Path,
    paths: &[&str],
    no_filters: bool,
) -> Result<Option<HashMap<String, String>>> {
    let mut cmd = git_cmd(git, top);
    cmd.arg("hash-object");
    if no_filters {
        cmd.arg("--no-filters");
    }
    cmd.arg("--stdin-paths")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut input = Vec::with_capacity(paths.iter().map(|p| p.len() + 1).sum());
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(b'\n');
    }
    let output = match git.run_command_with_stdin(cmd, input) {
        Ok(output) => output,
        Err(crate::session::process::BoundedCommandError::Timeout) => {
            return Err(git.timeout_error(top, "hash-object"));
        }
        Err(_) => return Ok(None),
    };
    if !output.status.success() {
        return Ok(None);
    }
    let Ok(stdout) = std::str::from_utf8(&output.stdout) else {
        return Ok(None);
    };
    let oids: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if oids.len() != paths.len()
        || !oids
            .iter()
            .all(|oid| oid.len() >= 40 && oid.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Ok(None);
    }
    Ok(Some(
        paths
            .iter()
            .zip(oids)
            .map(|(&path, oid)| (path.to_owned(), oid.to_owned()))
            .collect(),
    ))
}

pub(super) fn hash_single_working_path(
    git: &Git,
    top: &Path,
    rel_path: &str,
    no_filters: bool,
) -> Result<Option<String>> {
    let abs_path = top.join(rel_path);
    let Ok(meta) = std::fs::symlink_metadata(&abs_path) else {
        return Ok(None);
    };
    if let Some(target_bytes) = read_symlink_target_bytes(&abs_path, &meta)? {
        return Ok(Some(git_blob_hash(&target_bytes)));
    }
    if !meta.is_file() {
        return Ok(None);
    }
    let file = match std::fs::File::open(&abs_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::msg(format!("{}: {error}", abs_path.display()))),
    };
    let mut cmd = git_cmd(git, top);
    cmd.arg("hash-object");
    let path_arg;
    if no_filters {
        cmd.args(["--no-filters", "--stdin"]);
    } else {
        path_arg = format!("--path={rel_path}");
        cmd.args(["--stdin", &path_arg]);
    }
    cmd.stdin(Stdio::from(file));
    let output = git.run_command(top, "hash-object", cmd)?;
    if !output.status.success() {
        return Err(Error::msg(format!(
            "git hash-object: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let oid = trimmed_utf8(output.stdout);
    Ok((!oid.is_empty()).then_some(oid))
}

/// Creates the neutral temp directory for `git diff --no-index`. For WSL2
/// repos, ensures a per-user `0700` ext4 staging root inside `<distro>` (even
/// when `linux_home` cache is cold) so contents never land in a shared `/tmp`
/// folder or cross DrvFS/9P (#988 SF-12).
fn create_neutral_diff_dir(git: &Git) -> Result<tempfile::TempDir> {
    if let Some((distro, diff_tmp_unc, diff_tmp_linux, app_dir)) = git.wsl_diff_tmp_spec() {
        let base = if cfg!(windows) {
            crate::wsl::ensure_private_diff_dir_unc(distro, diff_tmp_linux, app_dir)?
        } else if let Some(base) = diff_tmp_unc {
            std::fs::create_dir_all(base).map_err(|error| {
                Error::msg(format!(
                    "create WSL neutral diff base {}: {error}",
                    base.display()
                ))
            })?;
            base.to_path_buf()
        } else {
            return tempfile::tempdir()
                .map_err(|error| Error::msg(format!("create neutral diff dir: {error}")));
        };
        return tempfile::Builder::new()
            .prefix("diff-")
            .tempdir_in(&base)
            .map_err(|error| Error::msg(format!("create WSL neutral diff dir: {error}")));
    }
    tempfile::tempdir().map_err(|error| Error::msg(format!("create neutral diff dir: {error}")))
}

fn run_git_neutral_no_index(
    git: &Git,
    neutral_dir: &Path,
    extra_args: &[&str],
    old_path: &Path,
    new_path: &Path,
) -> Result<Vec<u8>> {
    let attrs_path = neutral_dir.join(".empty-attributes");
    std::fs::write(&attrs_path, b"")
        .map_err(|error| Error::msg(format!("write neutral attributes: {error}")))?;
    let attrs_cfg = format!("core.attributesfile={}", git.path_arg_for_git(&attrs_path));
    let old_s = git.path_arg_for_git(old_path);
    let new_s = git.path_arg_for_git(new_path);
    let mut args = vec![
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.safecrlf=false",
        "-c",
        attrs_cfg.as_str(),
        "diff",
        "--no-index",
        "--ignore-cr-at-eol",
    ];
    args.extend_from_slice(extra_args);
    args.extend_from_slice(&[
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--",
        old_s.as_str(),
        new_s.as_str(),
    ]);
    run_git_diff_allow_changes(git, neutral_dir, &args)
}

pub(super) fn no_index_numstat(
    git: &Git,
    top: &Path,
    old_blob_id: Option<&str>,
    abs_new: &Path,
    symlink_new_bytes: Option<&[u8]>,
) -> Result<DiffCounts> {
    let neutral_dir = create_neutral_diff_dir(git)?;
    let mut old_tmp = tempfile::NamedTempFile::new_in(neutral_dir.path())
        .map_err(|error| Error::msg(format!("create temp file: {error}")))?;
    if let Some(oid) = old_blob_id {
        write_blob_to_temp(git, top, oid, &mut old_tmp)?;
    }
    let old_path = old_tmp.into_temp_path();

    let new_temp_holder = if let Some(bytes) = symlink_new_bytes {
        let mut tmp = tempfile::NamedTempFile::new_in(neutral_dir.path())
            .map_err(|error| Error::msg(format!("create temp file: {error}")))?;
        tmp.write_all(bytes)
            .and_then(|()| tmp.as_file_mut().flush())
            .map_err(|error| Error::msg(format!("write temp file: {error}")))?;
        Some(tmp.into_temp_path())
    } else {
        None
    };
    let new_path: &Path = new_temp_holder.as_deref().unwrap_or(abs_new);

    let out = run_git_neutral_no_index(
        git,
        neutral_dir.path(),
        &["--numstat", "-z"],
        &old_path,
        new_path,
    )?;
    let parsed = parse_numstat_z(&out)?;
    Ok(parsed
        .into_iter()
        .next()
        .map(|entry| entry.counts)
        .unwrap_or(DiffCounts::Lines {
            added: 0,
            removed: 0,
        }))
}

pub(super) fn diff_hunks_no_index(
    git: &Git,
    old_bytes: &[u8],
    new_bytes: &[u8],
) -> Result<Vec<DiffHunk>> {
    let dir = create_neutral_diff_dir(git)?;
    let old_path = dir.path().join("old");
    let new_path = dir.path().join("new");
    std::fs::write(&old_path, old_bytes)
        .map_err(|error| Error::msg(format!("write diff old temp: {error}")))?;
    std::fs::write(&new_path, new_bytes)
        .map_err(|error| Error::msg(format!("write diff new temp: {error}")))?;
    let raw = run_git_neutral_no_index(git, dir.path(), &["-U3"], &old_path, &new_path)?;
    parse_hunks(&raw)
}

fn file_mode_for_meta(meta: &std::fs::Metadata) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            return "100755";
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    "100644"
}

/// Computes the lowercase hex git blob object id (`sha1("blob <len>\0" + data)`).
pub(crate) fn git_blob_hash(data: &[u8]) -> String {
    let mut hasher = Sha1::new();
    let header = format!("blob {}\0", data.len());
    hasher.update(header.as_bytes());
    hasher.update(data);
    hasher.hex()
}

/// Replaces each `\r\n` pair with `\n` in a single pass, leaving lone `\r` and all other bytes intact.
pub(super) fn normalize_crlf_to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut start = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\r' && bytes[i + 1] == b'\n' {
            out.extend_from_slice(&bytes[start..i]);
            start = i + 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    out.extend_from_slice(&bytes[start..]);
    out
}

/// Returns true when the working-tree regular file at `abs_path` hashes to `git_oid` after
/// single-pass `\r\n` -> `\n` normalization within `MAX_READ_BYTES`.
pub(super) fn working_file_matches_crlf_git_oid(abs_path: &Path, git_oid: &str) -> bool {
    if git_oid.len() != 40 || !git_oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(abs_path) else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_READ_BYTES {
        return false;
    }
    let Ok(file) = std::fs::File::open(abs_path) else {
        return false;
    };
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let Ok(read) = file.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes) else {
        return false;
    };
    if read as u64 > MAX_READ_BYTES {
        return false;
    }
    let normalized = normalize_crlf_to_lf(&bytes);
    git_blob_hash(&normalized).eq_ignore_ascii_case(git_oid)
}

#[cfg(test)]
mod wsl_symlink_tests {
    use super::*;

    #[test]
    fn wsl_lx_symlink_wins_when_is_symlink_is_true_and_native_read_link_fails() {
        let target = b"fixture.txt";
        // Matches Windows rustc 1.100+ over P9NP: `is_symlink()` is true for
        // `IO_REPARSE_TAG_LX_SYMLINK` (0xA000001D), while `std::fs::read_link`
        // fails with ERROR_INVALID_FUNCTION.
        let bytes = read_symlink_target_bytes_with_readers(
            true,
            || Err(Error::msg("os error 1: Incorrect function")),
            || Ok(Some(target.to_vec())),
        )
        .unwrap()
        .expect("WSL LX symlink bytes must win over unsupported native read_link");
        assert_eq!(bytes, target);

        let raw = working_raw_for_symlink_bytes(bytes);
        assert_eq!(raw.mode, "120000");
        assert_eq!(
            raw.symlink_blob_id.as_deref(),
            Some(git_blob_hash(target).as_str())
        );
        assert_eq!(raw.symlink_target_bytes.as_deref(), Some(target.as_slice()));
        assert_eq!(raw.added_lines, 1);
        assert_eq!(hunks_for_added_text(target)[0].header, "@@ -0,0 +1 @@");

        // On non-WSL / non-LX paths (`wsl_lx_read_link` returns `Ok(None)`),
        // native `read_link` errors are still preserved.
        let native_err = read_symlink_target_bytes_with_readers(
            true,
            || Err(Error::msg("native read_link permission denied")),
            || Ok(None),
        )
        .unwrap_err()
        .to_string();
        assert!(native_err.contains("native read_link permission denied"));

        // When WSL LX readlink or tag query fails (`Err`), it fails closed
        // without calling native `read_link`.
        let wsl_err = read_symlink_target_bytes_with_readers(
            true,
            || unreachable!("native read_link must not run after WSL LX error"),
            || Err(Error::wsl("readlink failed (exit Some(1))")),
        )
        .unwrap_err()
        .to_string();
        assert!(wsl_err.contains("readlink failed"));
    }

    #[test]
    fn wsl_reparse_symlink_fallback_populates_raw_meta_size_and_never_reads_referent_on_error() {
        let dir = tempfile::tempdir().unwrap();
        // Use a real readable file holding secret referent content so any
        // accidental fallthrough to `File::open` on readlink failure would
        // leak `SECRET-REFERENT-CONTENT` instead of failing closed.
        let path_with_referent = dir.path().join("symlink-fixture");
        std::fs::write(&path_with_referent, b"SECRET-REFERENT-CONTENT\n").unwrap();
        let target = b"fixture.txt";
        let expected_oid = git_blob_hash(target);

        let raw = inspect_working_raw_with(&path_with_referent, |_, _| Ok(Some(target.to_vec())))
            .expect("WSL symlink fallback must yield WorkingRawInfo");
        assert_eq!(raw.mode, "120000");
        assert_eq!(raw.symlink_blob_id.as_deref(), Some(expected_oid.as_str()));
        assert_eq!(raw.symlink_target_bytes.as_deref(), Some(target.as_slice()));
        assert!(!raw.binary);
        assert_eq!(raw.added_lines, 1);

        let meta = inspect_working_meta_with(&path_with_referent, |_, _| Ok(Some(target.to_vec())))
            .expect("WSL symlink fallback must yield mode 120000 and blob oid");
        assert_eq!(meta.mode, "120000");
        assert_eq!(meta.symlink, Some((expected_oid, target.to_vec())));

        assert_eq!(
            working_path_size_with(&path_with_referent, |_, _| Ok(Some(target.to_vec()))).unwrap(),
            target.len() as u64
        );
        assert_eq!(
            read_working_bytes_with(&path_with_referent, |_, _| Ok(Some(target.to_vec()))).unwrap(),
            target
        );

        // Silent readlink failure (exit 1 empty stderr), empty output, or
        // indeterminate reparse tag query ALL surface as `Err` from the WSL
        // probe and MUST fail closed — never opening the file on disk.
        for failure in [
            crate::wsl::classify_lx_readlink_result("Ubuntu", "/r/s", Some(1), false, b"", b"")
                .unwrap_err(),
            crate::wsl::classify_lx_readlink_result("Ubuntu", "/r/s", Some(0), true, b"", b"")
                .unwrap_err(),
            Error::wsl("cannot query WSL2 reparse tag"),
        ] {
            let msg = failure.to_string();
            assert!(
                working_path_size_with(&path_with_referent, |_, _| Err(Error::wsl(msg.clone())))
                    .is_err()
            );
            assert!(
                read_working_bytes_with(&path_with_referent, |_, _| Err(Error::wsl(msg.clone())))
                    .is_err()
            );
            assert!(
                inspect_working_meta_with(&path_with_referent, |_, _| Err(Error::wsl(msg.clone())))
                    .is_none()
            );
            assert!(
                inspect_working_raw_with(&path_with_referent, |_, _| Err(Error::wsl(msg)))
                    .is_none()
            );
        }
    }
}
