#[cfg(not(test))]
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gpui::{div, prelude::FluentBuilder, px, Div, ParentElement, Styled, Window, WindowAppearance};

pub(crate) use super::desktop::*;

// Windows 10 draws the window's 1px frame border in the nonclient area, and the hidden
// titlebar leaves none along the top edge; Windows 11 draws the border over the whole window.
static WINDOWS_10: LazyLock<bool> = LazyLock::new(|| {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|build| build.parse::<u32>().ok())
        .is_some_and(|build| build < 22000)
});

pub(crate) fn system_reduce_motion() -> bool {
    use std::ffi::c_void;
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut animations_enabled = BOOL(1);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut animations_enabled as *mut BOOL).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
        .is_ok()
    };
    ok && !animations_enabled.as_bool()
}

// The native side borders blend with the desktop behind the window, not with the caption bar,
// so the line is an opaque gray sampled from them rather than a tint of the theme. They are dark
// when GPUI asks DWM for a dark frame, which follows Windows' mode as `appearance()` reports it.
pub(super) fn top_frame_border(titlebar: Div, window: &Window) -> Div {
    let color = match window.appearance() {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => 0x202122,
        WindowAppearance::Light | WindowAppearance::VibrantLight => 0x6c6c6d,
    };
    titlebar.when(
        *WINDOWS_10 && !window.is_maximized() && !window.is_fullscreen(),
        |titlebar| {
            titlebar.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(1. / window.scale_factor()))
                    .bg(gpui::rgb(color)),
            )
        },
    )
}

/// The icon file Runner writes next to its own data so Windows can find it
/// for toast notifications (see `ensure_windows_toast_icon`).
const TOAST_ICON_FILE_NAME: &str = "runner.ico";

/// The app's icon, embedded at compile time from `assets/icon.ico` (the same
/// file the Windows build embeds into `Runner.exe`).
const ICON_BYTES: &[u8] = include_bytes!("../../../../assets/icon.ico");

/// Registers Runner's icon for its Windows toast notifications.
///
/// GPUI only writes `DisplayName` into the AppUserModelId key, and the
/// installer only gives installed builds a Start menu shortcut to resolve the
/// icon from, so portable and dev builds show a generic placeholder. Writing
/// the icon file next to Runner's data and pointing `IconUri` at it covers
/// every build. Best effort: any failure is swallowed so startup never breaks
/// over a cosmetic registration.
#[cfg(not(test))]
pub(crate) fn ensure_windows_toast_icon(app_id: &str, app_data_dir: &Path) {
    if let Err(error) = ensure_windows_toast_icon_inner(app_id, app_data_dir) {
        eprintln!("Runner Windows toast icon registration failed: {error}");
    }
}

#[cfg(not(test))]
fn ensure_windows_toast_icon_inner(app_id: &str, app_data_dir: &Path) -> io::Result<()> {
    let icon_path = write_toast_icon(app_data_dir)?;
    ensure_registry_values(app_id, &icon_path)
}

/// Writes the icon bytes under `app_data_dir` when the file is missing or
/// stale, and returns its path.
fn write_toast_icon(app_data_dir: &Path) -> io::Result<PathBuf> {
    let icon_path = app_data_dir.join(TOAST_ICON_FILE_NAME);
    let needs_write = match std::fs::read(&icon_path) {
        Ok(existing) => existing != ICON_BYTES,
        Err(_) => true,
    };
    if needs_write {
        std::fs::create_dir_all(app_data_dir)?;
        std::fs::write(&icon_path, ICON_BYTES)?;
    }
    Ok(icon_path)
}

/// Registry key Windows consults for an unpackaged app's toast name and icon.
fn app_user_model_id_key(app_id: &str) -> String {
    format!(r"Software\Classes\AppUserModelId\{app_id}")
}

#[cfg(not(test))]
fn ensure_registry_values(app_id: &str, icon_path: &Path) -> io::Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    let icon_uri = icon_path.as_os_str();
    let (key, _) =
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(app_user_model_id_key(app_id))?;
    if key.get_value::<String, _>("DisplayName").ok().as_deref() != Some("Runner") {
        key.set_value("DisplayName", &"Runner")?;
    }
    if key.get_value::<OsString, _>("IconUri").ok().as_deref() != Some(icon_uri) {
        key.set_value("IconUri", &icon_uri)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn toast_registry_key_scopes_to_the_app_identifier() {
        assert_eq!(
            app_user_model_id_key("com.wycstudios.runner"),
            r"Software\Classes\AppUserModelId\com.wycstudios.runner"
        );
        assert_eq!(
            app_user_model_id_key("com.wycstudios.runner-dev"),
            r"Software\Classes\AppUserModelId\com.wycstudios.runner-dev"
        );
    }

    #[test]
    fn write_toast_icon_creates_missing_file_and_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("nested").join("runner-dev");

        let icon_path = write_toast_icon(&data_dir).unwrap();

        assert_eq!(icon_path, data_dir.join(TOAST_ICON_FILE_NAME));
        assert_eq!(std::fs::read(&icon_path).unwrap(), ICON_BYTES);
    }

    #[test]
    fn write_toast_icon_overwrites_stale_contents() {
        let dir = tempfile::tempdir().unwrap();
        let icon_path = dir.path().join(TOAST_ICON_FILE_NAME);
        std::fs::write(&icon_path, b"stale-icon-bytes").unwrap();

        let written = write_toast_icon(dir.path()).unwrap();

        assert_eq!(written, icon_path);
        assert_eq!(std::fs::read(&icon_path).unwrap(), ICON_BYTES);
    }

    #[test]
    fn write_toast_icon_skips_rewrite_when_bytes_match() {
        let dir = tempfile::tempdir().unwrap();
        let icon_path = write_toast_icon(dir.path()).unwrap();
        let sentinel_mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&icon_path)
            .unwrap()
            .set_modified(sentinel_mtime)
            .unwrap();
        let before = std::fs::metadata(&icon_path).unwrap().modified().unwrap();

        let written = write_toast_icon(dir.path()).unwrap();
        let after = std::fs::metadata(&written).unwrap().modified().unwrap();

        assert_eq!(written, icon_path);
        assert_eq!(after, before);
        assert_eq!(std::fs::read(&written).unwrap(), ICON_BYTES);
    }
}
