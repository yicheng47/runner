use super::OverrideValidationError;
use std::path::{Path, PathBuf};
pub fn validate_executable_path(path: &Path) -> std::result::Result<(), OverrideValidationError> {
    if !path.is_absolute() {
        return Err(validation_error(
            "not_absolute",
            "Choose an absolute executable path.",
        ));
    }
    let metadata = std::fs::metadata(path)
        .map_err(|_| validation_error("not_found", "File does not exist."))?;
    if !metadata.is_file() {
        return Err(validation_error("not_file", "Not a regular file."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(validation_error(
                "not_executable",
                "Not an executable file.",
            ));
        }
    }
    Ok(())
}
pub fn validation_error(code: &str, message: impl Into<String>) -> OverrideValidationError {
    OverrideValidationError {
        code: code.to_string(),
        message: message.into(),
    }
}
#[cfg(windows)]
pub const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

#[cfg(windows)]
pub fn current_pathext() -> String {
    std::env::var("PATHEXT").unwrap_or_else(|_| DEFAULT_PATHEXT.to_string())
}

#[cfg(windows)]
pub fn find_executable_with_pathext(
    command: &str,
    path: &str,
    extensions: &str,
) -> Option<PathBuf> {
    for entry in std::env::split_paths(path).filter(|entry| !entry.as_os_str().is_empty()) {
        for extension in extensions
            .split(';')
            .filter(|extension| !extension.is_empty())
        {
            let candidate = entry.join(format!("{command}{extension}"));
            if validate_executable_path(&candidate).is_ok() {
                return Some(candidate);
            }
        }
        if !Path::new(command)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extensions.split(';').any(|suffix| {
                    suffix
                        .strip_prefix('.')
                        .is_some_and(|suffix| extension.eq_ignore_ascii_case(suffix))
                })
            })
        {
            continue;
        }
        let candidate = entry.join(command);
        if validate_executable_path(&candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

pub fn find_executable(command: &str, path: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let extensions = current_pathext();
        find_executable_with_pathext(command, path, &extensions)
    }
    #[cfg(not(windows))]
    {
        for entry in std::env::split_paths(path).filter(|entry| !entry.as_os_str().is_empty()) {
            let candidate = entry.join(command);
            if validate_executable_path(&candidate).is_ok() {
                return Some(candidate);
            }
        }
        None
    }
}
