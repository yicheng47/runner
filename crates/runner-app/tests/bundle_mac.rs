#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("script/bundle-mac")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new("bash")
        .arg(script())
        .args(args)
        .output()
        .unwrap()
}

fn bundle_version() -> String {
    let output = run(&["--print-version"]);
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn plist_value<'a>(plist: &'a str, key: &str) -> &'a str {
    let marker = format!("<key>{key}</key>");
    let after_key = plist.split_once(&marker).unwrap().1;
    let after_open = after_key.split_once("<string>").unwrap().1;
    after_open.split_once("</string>").unwrap().0
}

fn plist_bool(plist: &str, key: &str) -> bool {
    let marker = format!("<key>{key}</key>");
    let value = plist.split_once(&marker).unwrap().1.trim_start();
    if value.starts_with("<true/>") {
        true
    } else if value.starts_with("<false/>") {
        false
    } else {
        panic!("{key} is not a plist boolean")
    }
}

fn plist_integer(plist: &str, key: &str) -> u64 {
    let marker = format!("<key>{key}</key>");
    let value = plist.split_once(&marker).unwrap().1.trim_start();
    value
        .strip_prefix("<integer>")
        .unwrap_or_else(|| panic!("{key} is not a plist integer"))
        .split_once("</integer>")
        .unwrap()
        .0
        .parse()
        .unwrap()
}

fn assert_update_preferences(plist: &str) {
    assert!(!plist_bool(plist, "SUAllowsAutomaticUpdates"));
    assert!(!plist_bool(plist, "SUAutomaticallyUpdate"));
    assert!(plist_bool(plist, "SUEnableAutomaticChecks"));
    assert!(!plist_bool(plist, "SUEnableSystemProfiling"));
    assert_eq!(
        plist_integer(plist, "SUScheduledCheckInterval"),
        6 * 60 * 60
    );
    let local_network = plist_value(plist, "NSLocalNetworkUsageDescription");
    assert!(
        !local_network.trim().is_empty(),
        "NSLocalNetworkUsageDescription must be non-empty"
    );
    let microphone = plist_value(plist, "NSMicrophoneUsageDescription");
    assert!(
        !microphone.trim().is_empty(),
        "NSMicrophoneUsageDescription must be non-empty"
    );
    assert!(
        microphone.to_ascii_lowercase().contains("microphone"),
        "NSMicrophoneUsageDescription should explain microphone usage: {microphone}"
    );
}

#[test]
fn nightly_plist_uses_the_production_identity_with_the_nightly_feed() {
    let output = run(&[
        "--channel",
        "nightly",
        "--stamp",
        "20260821.1432",
        "--sha",
        "abc1234",
        "--print-plist",
    ]);
    assert!(output.status.success());
    let plist = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        plist_value(&plist, "CFBundleIdentifier"),
        "com.wycstudios.runner"
    );
    assert_eq!(plist_value(&plist, "CFBundleName"), "Runner");
    assert_eq!(plist_value(&plist, "CFBundleDisplayName"), "Runner");
    assert_eq!(plist_value(&plist, "CFBundleExecutable"), "Runner");
    assert_eq!(
        plist_value(&plist, "SUFeedURL"),
        "https://github.com/yicheng47/runner/releases/download/nightly/appcast.xml"
    );
    assert_eq!(plist_value(&plist, "CFBundleShortVersionString"), "abc1234");
    assert_eq!(plist_value(&plist, "CFBundleVersion"), "20260821.1432");
    assert_eq!(
        plist_value(&plist, "SUPublicEDKey"),
        "X2r1GfMmzcCS/9//sSUyyBNxMajjcMqVwQeHHKtAHMs="
    );
    assert_update_preferences(&plist);
}

#[test]
fn preview_nightly_plist_reads_its_own_feed() {
    let output = run(&[
        "--channel",
        "preview-nightly",
        "--stamp",
        "20260821.1432",
        "--sha",
        "abc1234",
        "--print-plist",
    ]);
    assert!(output.status.success());
    let plist = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        plist_value(&plist, "CFBundleIdentifier"),
        "com.wycstudios.runner"
    );
    assert_eq!(plist_value(&plist, "CFBundleName"), "Runner");
    assert_eq!(
        plist_value(&plist, "SUFeedURL"),
        "https://github.com/yicheng47/runner/releases/download/preview-nightly/appcast.xml"
    );
    assert_eq!(plist_value(&plist, "CFBundleShortVersionString"), "abc1234");
    assert_eq!(plist_value(&plist, "CFBundleVersion"), "20260821.1432");
    assert_update_preferences(&plist);
    let nightly = run(&[
        "--channel",
        "nightly",
        "--stamp",
        "20260821.1432",
        "--sha",
        "abc1234",
        "--print-plist",
    ]);
    assert_eq!(
        plist.replace("/download/preview-nightly/", "/download/nightly/"),
        String::from_utf8(nightly.stdout).unwrap()
    );
}

#[test]
fn production_plist_keeps_the_marketing_version_separate_from_the_stamp() {
    let version = bundle_version();
    let output = run(&[
        "--channel",
        "production",
        "--stamp",
        "20260821.1432",
        "--sha",
        "abc1234",
        "--print-plist",
    ]);
    assert!(output.status.success());
    let plist = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        plist_value(&plist, "CFBundleIdentifier"),
        "com.wycstudios.runner"
    );
    assert_eq!(plist_value(&plist, "CFBundleName"), "Runner");
    assert_eq!(plist_value(&plist, "CFBundleExecutable"), "Runner");
    assert_eq!(
        plist_value(&plist, "SUFeedURL"),
        "https://github.com/yicheng47/runner/releases/latest/download/appcast.xml"
    );
    assert_eq!(
        plist_value(&plist, "CFBundleShortVersionString"),
        version.strip_suffix("-nightly").unwrap_or(&version)
    );
    assert_eq!(plist_value(&plist, "CFBundleVersion"), "20260821.1432");
    assert_eq!(
        plist_value(&plist, "SUPublicEDKey"),
        "X2r1GfMmzcCS/9//sSUyyBNxMajjcMqVwQeHHKtAHMs="
    );
    assert_update_preferences(&plist);
}

#[test]
fn channel_plists_only_differ_in_the_feed_and_short_version() {
    let [mut nightly, production] = ["nightly", "production"].map(|channel| {
        let output = run(&[
            "--channel",
            channel,
            "--stamp",
            "20260821.1432",
            "--sha",
            "abc1234",
            "--print-plist",
        ]);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    });
    for key in ["SUFeedURL", "CFBundleShortVersionString"] {
        let nightly_value = plist_value(&nightly, key);
        let production_value = plist_value(&production, key);
        assert_ne!(nightly_value, production_value);
        nightly = nightly.replace(
            &format!("<key>{key}</key>\n    <string>{nightly_value}</string>"),
            &format!("<key>{key}</key>\n    <string>{production_value}</string>"),
        );
    }
    assert_eq!(nightly, production);
}

#[test]
fn intel_plists_read_the_intel_feed_of_their_channel() {
    for (channel, feed) in [
        (
            "nightly",
            "https://github.com/yicheng47/runner/releases/download/nightly/appcast-x64.xml",
        ),
        (
            "preview-nightly",
            "https://github.com/yicheng47/runner/releases/download/preview-nightly/appcast-x64.xml",
        ),
        (
            "production",
            "https://github.com/yicheng47/runner/releases/latest/download/appcast-x64.xml",
        ),
    ] {
        let [apple_silicon, intel] = [None, Some("x64")].map(|arch| {
            let mut args = vec![
                "--channel",
                channel,
                "--stamp",
                "20260821.1432",
                "--sha",
                "abc1234",
                "--print-plist",
            ];
            if let Some(arch) = arch {
                args.extend(["--arch", arch]);
            }
            let output = run(&args);
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        });
        assert_eq!(plist_value(&intel, "SUFeedURL"), feed);
        assert_eq!(
            intel.replace("/appcast-x64.xml", "/appcast.xml"),
            apple_silicon,
            "{channel}"
        );
    }
    let explicit = run(&[
        "--channel",
        "nightly",
        "--arch",
        "arm64",
        "--stamp",
        "20260821.1432",
        "--sha",
        "abc1234",
        "--print-plist",
    ]);
    assert!(explicit.status.success());
    assert_eq!(
        plist_value(&String::from_utf8(explicit.stdout).unwrap(), "SUFeedURL"),
        "https://github.com/yicheng47/runner/releases/download/nightly/appcast.xml"
    );
    let universal = run(&[
        "--channel",
        "nightly",
        "--arch",
        "universal",
        "--print-plist",
    ]);
    assert!(!universal.status.success());
}

#[test]
fn stamp_uses_two_ordered_signed_32_bit_components() {
    let output = run(&[
        "--channel",
        "nightly",
        "--stamp",
        "20260821.1432",
        "--print-stamp",
    ]);
    assert!(output.status.success());
    let stamp = String::from_utf8(output.stdout).unwrap();
    let stamp = stamp.trim();
    let components = stamp
        .split('.')
        .map(|component| component.parse::<u32>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(components, vec![20_260_821, 1_432]);
    assert!(components
        .iter()
        .all(|component| *component < i32::MAX as u32));

    let invalid = run(&[
        "--channel",
        "nightly",
        "--stamp",
        "202608211432",
        "--print-stamp",
    ]);
    assert!(!invalid.status.success());
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn all_channel_and_arch_plists_declare_microphone_usage_description() {
    for channel in ["nightly", "preview-nightly", "production"] {
        for arch in ["arm64", "x64"] {
            let output = run(&[
                "--channel",
                channel,
                "--arch",
                arch,
                "--stamp",
                "20260821.1432",
                "--sha",
                "abc1234",
                "--print-plist",
            ]);
            assert!(
                output.status.success(),
                "{channel}/{arch}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let plist = String::from_utf8(output.stdout).unwrap();
            assert_update_preferences(&plist);
            #[cfg(target_os = "macos")]
            {
                use std::io::Write;
                use std::process::Stdio;
                let mut child = Command::new("plutil")
                    .args(["-lint", "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(plist.as_bytes())
                    .unwrap();
                let lint = child.wait_with_output().unwrap();
                assert!(
                    lint.status.success(),
                    "plutil -lint failed for {channel}/{arch}: {}{}",
                    String::from_utf8_lossy(&lint.stdout),
                    String::from_utf8_lossy(&lint.stderr)
                );
            }
        }
    }
}

#[test]
fn macos_entitlements_plist_only_enables_audio_input() {
    let path = repo_root().join("packaging/macos/entitlements.plist");
    let raw =
        std::fs::read_to_string(&path).expect("packaging/macos/entitlements.plist must exist");
    let keys: Vec<&str> = raw
        .split("<key>")
        .skip(1)
        .map(|part| part.split_once("</key>").unwrap().0)
        .collect();
    assert_eq!(keys, vec!["com.apple.security.device.audio-input"]);
    assert!(plist_bool(&raw, "com.apple.security.device.audio-input"));

    #[cfg(target_os = "macos")]
    {
        let lint = Command::new("plutil")
            .args(["-lint"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            lint.status.success(),
            "plutil -lint failed: {}{}",
            String::from_utf8_lossy(&lint.stdout),
            String::from_utf8_lossy(&lint.stderr)
        );
        let json = Command::new("plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(json.status.success());
        let parsed: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({ "com.apple.security.device.audio-input": true })
        );
    }
}

#[cfg(target_os = "macos")]
mod macos_signing {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::Path;
    use std::process::Stdio;

    const TEST_IDENTITY: &str = "Developer ID Application: Runner Test (TESTTEAM01)";

    fn minimal_plist(bundle_id: &str, executable: &str, package_type: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>{executable}</string>
    <key>CFBundleIdentifier</key>
    <string>{bundle_id}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>{executable}</string>
    <key>CFBundlePackageType</key>
    <string>{package_type}</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
</dict>
</plist>
"#
        )
    }

    fn copy_executable(src: &Path, dst: &Path) {
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(src, dst).unwrap();
        let mut perms = fs::metadata(dst).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(dst, perms).unwrap();
    }

    fn build_fixture_bundle(root: &Path) -> PathBuf {
        let stubs = root.join("stubs");
        fs::create_dir_all(&stubs).unwrap();

        let exe_src = stubs.join("main.c");
        let exe_bin = stubs.join("stub-exe");
        fs::write(&exe_src, "int main(void) { return 0; }\n").unwrap();
        let cc_exe = Command::new("cc")
            .arg(&exe_src)
            .arg("-o")
            .arg(&exe_bin)
            .output()
            .unwrap();
        assert!(
            cc_exe.status.success(),
            "cc stub executable failed: {}",
            String::from_utf8_lossy(&cc_exe.stderr)
        );

        let dylib_src = stubs.join("sparkle.c");
        let dylib_bin = stubs.join("Sparkle");
        fs::write(&dylib_src, "int sparkle_stub(void) { return 0; }\n").unwrap();
        let cc_dylib = Command::new("cc")
            .args([
                "-dynamiclib",
                "-install_name",
                "@rpath/Sparkle.framework/Versions/B/Sparkle",
            ])
            .arg(&dylib_src)
            .arg("-o")
            .arg(&dylib_bin)
            .output()
            .unwrap();
        assert!(
            cc_dylib.status.success(),
            "cc stub dylib failed: {}",
            String::from_utf8_lossy(&cc_dylib.stderr)
        );

        let plist_output = run(&[
            "--channel",
            "production",
            "--arch",
            "arm64",
            "--stamp",
            "20260821.1432",
            "--sha",
            "abc1234",
            "--print-plist",
        ]);
        assert!(plist_output.status.success());

        let app = root.join("Runner.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(app.join("Contents/Info.plist"), &plist_output.stdout).unwrap();
        copy_executable(&exe_bin, &app.join("Contents/MacOS/Runner"));
        copy_executable(&exe_bin, &app.join("Contents/MacOS/runner-agent-cli"));

        let sparkle = app.join("Contents/Frameworks/Sparkle.framework");
        let version_b = sparkle.join("Versions/B");
        fs::create_dir_all(version_b.join("Resources")).unwrap();
        fs::create_dir_all(version_b.join("XPCServices")).unwrap();
        copy_executable(&dylib_bin, &version_b.join("Sparkle"));
        fs::write(
            version_b.join("Resources/Info.plist"),
            minimal_plist("org.sparkle-project.Sparkle", "Sparkle", "FMWK"),
        )
        .unwrap();
        copy_executable(&exe_bin, &version_b.join("Autoupdate"));

        let updater = version_b.join("Updater.app");
        copy_executable(&exe_bin, &updater.join("Contents/MacOS/Updater"));
        fs::write(
            updater.join("Contents/Info.plist"),
            minimal_plist("org.sparkle-project.Updater", "Updater", "APPL"),
        )
        .unwrap();

        let installer = version_b.join("XPCServices/Installer.xpc");
        copy_executable(&exe_bin, &installer.join("Contents/MacOS/Installer"));
        fs::write(
            installer.join("Contents/Info.plist"),
            minimal_plist("org.sparkle-project.Installer", "Installer", "XPC!"),
        )
        .unwrap();

        let downloader = version_b.join("XPCServices/Downloader.xpc");
        copy_executable(&exe_bin, &downloader.join("Contents/MacOS/Downloader"));
        fs::write(
            downloader.join("Contents/Info.plist"),
            minimal_plist("org.sparkle-project.Downloader", "Downloader", "XPC!"),
        )
        .unwrap();

        symlink("B", sparkle.join("Versions/Current")).unwrap();
        symlink("Versions/Current/Sparkle", sparkle.join("Sparkle")).unwrap();
        symlink("Versions/Current/Resources", sparkle.join("Resources")).unwrap();
        symlink("Versions/Current/XPCServices", sparkle.join("XPCServices")).unwrap();

        // Pre-sign Downloader.xpc with a distinct entitlement to verify that
        // --preserve-metadata=entitlements keeps it intact without adding audio-input.
        let downloader_ent = stubs.join("downloader.entitlements.plist");
        fs::write(
            &downloader_ent,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.network.client</key>
    <true/>
</dict>
</plist>
"#,
        )
        .unwrap();
        let presign = Command::new("/usr/bin/codesign")
            .args(["--force", "--timestamp=none", "--entitlements"])
            .arg(&downloader_ent)
            .args(["--sign", "-"])
            .arg(&downloader)
            .output()
            .unwrap();
        assert!(
            presign.status.success(),
            "pre-signing Downloader.xpc failed: {}",
            String::from_utf8_lossy(&presign.stderr)
        );

        app
    }

    fn read_entitlements(target: &Path) -> Option<serde_json::Value> {
        let output = Command::new("/usr/bin/codesign")
            .args(["-d", "--entitlements", "-", "--xml"])
            .arg(target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "codesign -d --entitlements failed for {}: {}",
            target.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        if output.stdout.is_empty() {
            return None;
        }
        let mut child = Command::new("plutil")
            .args(["-convert", "json", "-o", "-", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&output.stdout)
            .unwrap();
        let converted = child.wait_with_output().unwrap();
        assert!(
            converted.status.success(),
            "plutil -convert json failed for {}: {}",
            target.display(),
            String::from_utf8_lossy(&converted.stderr)
        );
        Some(serde_json::from_slice(&converted.stdout).unwrap())
    }

    fn has_hardened_runtime(target: &Path) -> bool {
        let output = Command::new("/usr/bin/codesign")
            .args(["-dv"])
            .arg(target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "codesign -dv failed for {}: {}",
            target.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        stderr.lines().any(|line| {
            line.contains("flags=0x")
                && line
                    .split_once("flags=0x")
                    .and_then(|(_, rest)| rest.split_once('('))
                    .and_then(|(_, rest)| rest.split_once(')'))
                    .is_some_and(|(flags, _)| flags.split(',').any(|flag| flag == "runtime"))
        })
    }

    fn assert_strict_verify_and_entitlement_scope(app: &Path) {
        let verify = Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict", "--verbose=2"])
            .arg(app)
            .output()
            .unwrap();
        assert!(
            verify.status.success(),
            "codesign --verify --deep --strict failed: {}",
            String::from_utf8_lossy(&verify.stderr)
        );

        let expected_app = serde_json::json!({
            "com.apple.security.device.audio-input": true
        });
        assert_eq!(read_entitlements(app), Some(expected_app.clone()));
        assert_eq!(
            read_entitlements(&app.join("Contents/MacOS/Runner")),
            Some(expected_app)
        );
        assert_eq!(
            read_entitlements(&app.join("Contents/MacOS/runner-agent-cli")),
            None,
            "bundled CLI sidecar must not carry extra entitlements"
        );

        let sparkle_b = app.join("Contents/Frameworks/Sparkle.framework/Versions/B");
        assert_eq!(
            read_entitlements(&sparkle_b.join("XPCServices/Downloader.xpc")),
            Some(serde_json::json!({ "com.apple.security.network.client": true })),
            "Downloader.xpc must preserve its existing entitlements without gaining audio-input"
        );
        for target in [
            sparkle_b.join("XPCServices/Installer.xpc"),
            sparkle_b.join("Autoupdate"),
            sparkle_b.join("Updater.app"),
            app.join("Contents/Frameworks/Sparkle.framework"),
        ] {
            assert_eq!(
                read_entitlements(&target),
                None,
                "Sparkle component {} must not carry entitlements",
                target.display()
            );
        }
    }

    #[test]
    fn sign_bundle_dev_seals_audio_input_on_app_only_and_passes_strict_verify() {
        let temp = tempfile::tempdir().unwrap();
        let app = build_fixture_bundle(temp.path());

        let output = Command::new("bash")
            .arg(script())
            .args(["--dev", "--sign-bundle"])
            .arg(&app)
            .env_remove("APPLE_SIGNING_IDENTITY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "bundle-mac --dev --sign-bundle failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_strict_verify_and_entitlement_scope(&app);
    }

    #[test]
    fn sign_bundle_release_identity_preserves_hardened_runtime_and_final_entitlements() {
        let temp = tempfile::tempdir().unwrap();
        let app = build_fixture_bundle(temp.path());

        // Forward to real /usr/bin/codesign while translating only the test
        // Developer ID and --timestamp so real hardened-runtime signing and
        // strict verification run without an Apple certificate in the keychain.
        let shim_dir = temp.path().join("bin");
        fs::create_dir_all(&shim_dir).unwrap();
        let log_file = temp.path().join("codesign.log");
        let shim = shim_dir.join("codesign");
        fs::write(
            &shim,
            format!(
                r#"#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "{log}"
args=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --timestamp)
            args+=(--timestamp=none)
            shift
            ;;
        --sign)
            args+=(--sign)
            if [[ "${{2:-}}" == "{identity}" ]]; then
                args+=(-)
            else
                args+=("${{2:-}}")
            fi
            shift 2
            ;;
        *)
            args+=("$1")
            shift
            ;;
    esac
done
exec /usr/bin/codesign "${{args[@]}}"
"#,
                log = log_file.display(),
                identity = TEST_IDENTITY,
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&shim).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&shim, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            shim_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let output = Command::new("bash")
            .arg(script())
            .args(["--sign-bundle"])
            .arg(&app)
            .env("APPLE_SIGNING_IDENTITY", TEST_IDENTITY)
            .env("PATH", path_env)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "bundle-mac --sign-bundle failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_strict_verify_and_entitlement_scope(&app);

        let sparkle_b = app.join("Contents/Frameworks/Sparkle.framework/Versions/B");
        for target in [
            app.clone(),
            app.join("Contents/MacOS/Runner"),
            app.join("Contents/MacOS/runner-agent-cli"),
            sparkle_b.join("XPCServices/Installer.xpc"),
            sparkle_b.join("XPCServices/Downloader.xpc"),
            sparkle_b.join("Autoupdate"),
            sparkle_b.join("Updater.app"),
            app.join("Contents/Frameworks/Sparkle.framework"),
        ] {
            assert!(
                has_hardened_runtime(&target),
                "hardened runtime flag missing on {}",
                target.display()
            );
        }

        let log = fs::read_to_string(&log_file).unwrap();
        let sign_calls: Vec<&str> = log
            .lines()
            .filter(|line| line.starts_with("--force "))
            .collect();
        assert_eq!(sign_calls.len(), 7, "expected 7 signing calls:\n{log}");
        for call in &sign_calls {
            assert!(
                call.contains("--options runtime --timestamp"),
                "missing hardened runtime or timestamp in call: {call}"
            );
            assert!(
                call.contains(&format!("--sign {TEST_IDENTITY}")),
                "missing signing identity in call: {call}"
            );
        }
        let downloader_call = sign_calls
            .iter()
            .find(|line| line.ends_with("Downloader.xpc"))
            .expect("Downloader.xpc signing call");
        assert!(downloader_call.contains("--preserve-metadata=entitlements"));
        assert!(!downloader_call.contains("--entitlements "));

        let cli_call = sign_calls
            .iter()
            .find(|line| line.ends_with("Contents/MacOS/runner-agent-cli"))
            .expect("runner-agent-cli signing call");
        assert!(!cli_call.contains("--entitlements "));

        let final_call = sign_calls.last().unwrap();
        assert!(
            final_call.ends_with(&app.display().to_string()),
            "final signing call must target enclosing app bundle: {final_call}"
        );
        assert!(
            final_call.contains("--entitlements ")
                && final_call.contains("packaging/macos/entitlements.plist"),
            "final app signing call must pass packaging/macos/entitlements.plist: {final_call}"
        );
    }

    #[test]
    fn sign_bundle_rejects_missing_identity_without_dev_flag() {
        let temp = tempfile::tempdir().unwrap();
        let app = build_fixture_bundle(temp.path());

        let output = Command::new("bash")
            .arg(script())
            .args(["--sign-bundle"])
            .arg(&app)
            .env_remove("APPLE_SIGNING_IDENTITY")
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("APPLE_SIGNING_IDENTITY"),
            "unexpected stderr: {stderr}"
        );
    }

    #[test]
    fn sign_bundle_rejects_missing_microphone_usage_description() {
        let temp = tempfile::tempdir().unwrap();
        let app = build_fixture_bundle(temp.path());
        fs::write(
            app.join("Contents/Info.plist"),
            minimal_plist("com.wycstudios.runner", "Runner", "APPL"),
        )
        .unwrap();

        let output = Command::new("bash")
            .arg(script())
            .args(["--dev", "--sign-bundle"])
            .arg(&app)
            .env_remove("APPLE_SIGNING_IDENTITY")
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("NSMicrophoneUsageDescription"),
            "unexpected stderr: {stderr}"
        );
    }
}
