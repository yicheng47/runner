use super::model::Runtime;

fn runtime_decorations(runtime: Runtime) -> &'static [&'static str] {
    super::runtime_declarative::declarative_spec(runtime).map_or(&[], |spec| spec.title_decorations)
}

pub fn preferred_title(
    title: Option<&str>,
    live: Option<&str>,
    persisted_live: Option<&str>,
    runtime: &str,
    cwd: Option<&str>,
) -> Option<String> {
    title.map(str::to_owned).or_else(|| {
        let parsed = Runtime::parse(runtime);
        if parsed.is_some_and(Runtime::is_shell) {
            return live
                .filter(|title| !title.trim().is_empty())
                .map(str::to_owned);
        }
        let extract = |raw: &str| match parsed {
            Some(runtime) => provider_title_for_runtime(raw, runtime, cwd),
            None => provider_title(raw, cwd),
        };
        live.and_then(extract)
            .or_else(|| persisted_live.and_then(extract))
    })
}

pub fn default_label(
    runtime: &str,
    command: &str,
    handle: Option<&str>,
    display_name: &str,
) -> String {
    if Runtime::parse(runtime).is_some_and(Runtime::is_shell) {
        return std::path::Path::new(command)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("shell")
            .to_owned();
    }
    handle
        .map(|handle| format!("@{handle}"))
        .unwrap_or_else(|| display_name.to_owned())
}

/// Extract a session topic from a raw PTY OSC title for an agent runtime.
///
/// For `pi`, Runner accepts only OSC titles prefixed with `π - ` or `pi - `
/// (such as stock `pi`'s `π - <name> - <cwd>` titles from `/name` or
/// `pi.setSessionName()`) so unbranded subprocess titles like `npm view …` or
/// `cmd.exe - …` are ignored instead of persisted as the chat title. Custom
/// `piConfig.name` brands and arbitrary `ctx.ui.setTitle()` text without those
/// prefixes are intentionally ignored.
pub fn osc_provider_title(raw: &str, runtime: Runtime, cwd: Option<&str>) -> Option<String> {
    let clean = sanitize_raw(raw);
    if runtime == Runtime::Pi && !has_pi_brand_prefix(&clean) {
        return None;
    }
    if matches!(runtime, Runtime::Codex | Runtime::Trae) && is_codex_rename_progress(&clean) {
        return None;
    }
    let clean = if runtime == Runtime::Omp {
        strip_omp_title_prefix(&clean)
    } else {
        clean.as_str()
    };
    let title = provider_title_clean(clean, cwd, runtime_decorations(runtime))?;
    if runtime == Runtime::Codex && is_codex_truncated_project_title(&title, cwd) {
        return None;
    }
    Some(title)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexLegacyTitleMatch {
    /// Incoming title is a temporary project-only replay matching the stored
    /// legacy title's project suffix (e.g. stored `Review | demo`, incoming
    /// `demo`). Ignore it without mutating the held title or database row.
    IgnoreProjectReplay,
    /// Incoming title is the exact same topic with the stored legacy project
    /// suffix removed (e.g. stored `Review | demo`, incoming `Review`).
    NormalizeSuffix,
}

const CODEX_TRUNCATED_PROJECT_MIN_PREFIX_CHARS: usize = 12;

fn is_windows_drive_prefix(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_leading_os_container(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().as_str(),
        "users"
            | "home"
            | "tmp"
            | "var"
            | "private"
            | "volumes"
            | "mnt"
            | "opt"
            | "usr"
            | "etc"
            | "srv"
            | "windows"
            | "program files"
            | "program files (x86)"
    )
}

fn codex_project_candidates(cwd: &str) -> Vec<&str> {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    let trimmed = trimmed
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| trimmed.strip_prefix(r"\\?\"))
        .unwrap_or(trimmed);
    let segments: Vec<&str> = trimmed
        .split(['/', '\\'])
        .filter(|segment| {
            !segment.is_empty()
                && *segment != "."
                && *segment != ".."
                && !is_windows_drive_prefix(segment)
        })
        .collect();
    if segments.len() <= 1 {
        return segments;
    }
    let start = if segments.len() > 2
        && segments[0].eq_ignore_ascii_case("private")
        && matches!(segments[1].to_ascii_lowercase().as_str(), "tmp" | "var")
    {
        2
    } else if is_leading_os_container(segments[0]) {
        1
    } else {
        0
    };
    segments[start..].to_vec()
}

fn is_codex_truncated_component(text: &str, component: &str) -> bool {
    let Some(prefix) = text.strip_suffix("...").or_else(|| text.strip_suffix('…')) else {
        return false;
    };
    prefix.chars().count() >= CODEX_TRUNCATED_PROJECT_MIN_PREFIX_CHARS
        && component.starts_with(prefix)
        && component.chars().count() > text.chars().count()
}

fn is_codex_truncated_project_title(text: &str, cwd: Option<&str>) -> bool {
    let Some(cwd) = cwd else {
        return false;
    };
    codex_project_candidates(cwd)
        .into_iter()
        .any(|component| is_codex_truncated_component(text, component))
}

fn is_codex_project_suffix(suffix: &str, cwd: Option<&str>) -> bool {
    let Some(cwd) = cwd else {
        return false;
    };
    codex_project_candidates(cwd)
        .into_iter()
        .any(|component| suffix == component || is_codex_truncated_component(suffix, component))
}

/// True when `stored` ends with Codex's former ` | <project-name>` suffix for `cwd`.
pub fn has_legacy_codex_project_suffix(stored: &str, cwd: Option<&str>) -> bool {
    let Some((topic, suffix)) = stored.rsplit_once(" | ") else {
        return false;
    };
    !topic.is_empty() && is_codex_project_suffix(suffix, cwd)
}

/// Classifies an incoming Codex topic against a saved legacy `topic | <project>`
/// `live_title` carried into the current generation.
pub fn classify_legacy_codex_title(
    stored: &str,
    incoming: &str,
    cwd: Option<&str>,
) -> Option<CodexLegacyTitleMatch> {
    if incoming.is_empty() {
        return None;
    }
    let (topic, suffix) = stored.rsplit_once(" | ")?;
    if topic.is_empty() || !is_codex_project_suffix(suffix, cwd) {
        return None;
    }
    if incoming == suffix {
        return Some(CodexLegacyTitleMatch::IgnoreProjectReplay);
    }
    if incoming == topic
        || provider_title_for_runtime(topic, Runtime::Codex, cwd).as_deref() == Some(incoming)
    {
        return Some(CodexLegacyTitleMatch::NormalizeSuffix);
    }
    None
}

/// Codex titles a thread `[<frame> ]renaming... <frame>[ | <project>]` while it names it.
fn is_codex_rename_progress(clean: &str) -> bool {
    let is_frame = |c: char| ('\u{2800}'..='\u{28ff}').contains(&c);
    let mut title = clean.trim();
    let mut chars = title.chars();
    if chars.next().is_some_and(is_frame) && chars.next() == Some(' ') {
        title = chars.as_str();
    }
    let Some(rest) = title.strip_prefix("renaming... ") else {
        return false;
    };
    let mut chars = rest.chars();
    chars.next().is_some_and(is_frame) && {
        let tail = chars.as_str();
        tail.is_empty() || tail.starts_with(" | ")
    }
}

pub fn provider_title(raw: &str, cwd: Option<&str>) -> Option<String> {
    provider_title_clean(&sanitize_raw(raw), cwd, &[])
}

pub fn provider_title_for_runtime(
    raw: &str,
    runtime: Runtime,
    cwd: Option<&str>,
) -> Option<String> {
    let clean = sanitize_raw(raw);
    let clean = if runtime == Runtime::Omp {
        strip_omp_title_prefix(&clean)
    } else {
        clean.as_str()
    };
    let title = provider_title_clean(clean, cwd, runtime_decorations(runtime))?;
    if runtime == Runtime::Codex && is_codex_truncated_project_title(&title, cwd) {
        return None;
    }
    Some(title)
}

pub fn provider_title_with_decorations(
    raw: &str,
    cwd: Option<&str>,
    extra_decorations: &[&str],
) -> Option<String> {
    provider_title_clean(&sanitize_raw(raw), cwd, extra_decorations)
}

fn sanitize_raw(raw: &str) -> String {
    raw.chars()
        .take(512)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn has_pi_brand_prefix(clean: &str) -> bool {
    let Some((left, _)) = clean.trim().split_once(" - ") else {
        return false;
    };
    let brand = left.trim();
    brand == "π" || brand.eq_ignore_ascii_case("pi")
}

/// oh-my-pi formats terminal titles as `π <sep>[ <label>]` (with `>` idle,
/// `!` attention, `:` static, or a single spinner glyph while working) or
/// `π:[ <label>]` when spinner titles are disabled.
fn strip_omp_title_prefix(clean: &str) -> &str {
    let trimmed = clean.trim();
    if let Some(rest) = trimmed.strip_prefix("π:") {
        return rest.trim();
    }
    let Some(rest) = trimmed.strip_prefix("π ") else {
        return clean;
    };
    let mut chars = rest.chars();
    let Some(sep) = chars.next() else {
        return clean;
    };
    let is_omp_sep = matches!(
        sep,
        '>' | '!' | ':' | '-' | '\\' | '|' | '/' | '○' | '◔' | '◑' | '◕' | '●'
    ) || ('\u{2800}'..='\u{28ff}').contains(&sep);
    if !is_omp_sep {
        return clean;
    }
    let tail = chars.as_str();
    if tail.is_empty() {
        ""
    } else if let Some(label) = tail.strip_prefix(' ') {
        label.trim()
    } else {
        clean
    }
}

fn provider_title_clean(
    clean: &str,
    cwd: Option<&str>,
    extra_decorations: &[&str],
) -> Option<String> {
    let mut title = trim_chrome(clean);
    // Codex animates ASCII prefixes in its OSC title; keep the topic stable.
    if let Some(("|" | "/" | "-" | "\\", rest)) = title.split_once(' ') {
        title = trim_chrome(rest);
    }
    // A blank leading item leaves its separator behind: `<frame> | <project>`.
    if let Some(rest) = title.strip_prefix('|') {
        title = trim_chrome(rest);
    }
    loop {
        let previous = title;
        for separator in [" | ", " — ", " - "] {
            if let Some((left, right)) = title.split_once(separator) {
                if decoration(trim_chrome(left), cwd, extra_decorations) {
                    title = trim_chrome(right);
                    break;
                }
            }
            if let Some((left, right)) = title.rsplit_once(separator) {
                if decoration(trim_chrome(right), cwd, extra_decorations) {
                    title = trim_chrome(left);
                    break;
                }
            }
        }
        if title == previous {
            return (!decoration(title, cwd, extra_decorations)).then(|| title.to_owned());
        }
    }
}

fn is_chrome(c: char) -> bool {
    c.is_whitespace()
        || ('\u{2800}'..='\u{28ff}').contains(&c)
        || ('◐'..='◓').contains(&c)
        || matches!(
            c,
            '✳' | '✻' | '✽' | '✶' | '✢' | '·' | '●' | '◌' | '⚠' | '✓' | '\u{fe0f}' | '\u{fe0e}'
        )
}

fn trim_chrome(text: &str) -> &str {
    text.trim_matches(is_chrome)
}

/// A status word plus the cage a provider blinks it in. Codex alternates
/// `[ ! ] Action Required` and `[ . ] Action Required` once a second to
/// blink its title (codex-rs `tui/src/chatwidget/status_surfaces.rs`), so
/// recognizing one phase and not the other makes our label flicker at the
/// same rate. Trim the cage and whatever sits inside it, rather than the
/// fillings we happen to have seen.
fn trim_caged_chrome(text: &str) -> &str {
    text.trim_matches(|c: char| is_chrome(c) || matches!(c, '[' | ']' | '!' | '.' | '…'))
}

fn decoration(text: &str, cwd: Option<&str>, extra_decorations: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    let trimmed = trim_caged_chrome(&lower);
    if matches!(
        trimmed,
        "" | "codex"
            | "claude"
            | "claude code"
            | "github copilot"
            | "copilot"
            | "opencode"
            | "gemini"
            | "gemini cli"
            | "antigravity"
            | "antigravity cli"
            | "agy"
            | "grok"
            | "grok build"
            | "trae"
            | "trae cli"
            | "trae cli 2.0"
            | "traecli"
            | "pi"
            | "π"
            | "new chat"
            | "new session"
            | "untitled"
            | "idle"
            | "ready"
            | "busy"
            | "working"
            | "thinking"
            | "running"
            | "waiting"
            | "done"
            | "starting"
            | "compacting"
            | "interrupted"
            | "action required"
            | "needs input"
            | "waiting for input"
            | "waiting for approval"
            | "waiting for response"
            | "responding"
            | "running tool"
            | "not responding"
    ) || lower.starts_with("running: ")
        || extra_decorations
            .iter()
            .any(|entry| trimmed.eq_ignore_ascii_case(entry))
    {
        return true;
    }
    // Codex shows the thread id until the thread has a name.
    if uuid::Uuid::try_parse(text).is_ok() {
        return true;
    }
    if text.starts_with(['/', '~', '\\'])
        || text
            .as_bytes()
            .get(1..3)
            .is_some_and(|s| s == b":\\" || s == b":/")
    {
        return true;
    }
    cwd.is_some_and(|cwd| {
        let cwd = cwd.trim_end_matches(['/', '\\']);
        text == cwd || cwd.rsplit(['/', '\\']).next() == Some(text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_titles_keep_manual_names_and_live_fallbacks() {
        assert_eq!(
            preferred_title(
                Some("My name"),
                Some("π - New topic - runner"),
                None,
                "pi",
                Some("/tmp/runner")
            )
            .as_deref(),
            Some("My name")
        );
        for (live, expected) in [
            ("π - Fresh topic - runner", "Fresh topic"),
            ("π - runner", "Stored topic"),
            ("", "Stored topic"),
        ] {
            assert_eq!(
                preferred_title(
                    None,
                    Some(live),
                    Some("Stored topic"),
                    "pi",
                    Some("/tmp/runner")
                )
                .as_deref(),
                Some(expected)
            );
        }
        assert_eq!(
            preferred_title(
                None,
                Some("π - runner"),
                Some("pi"),
                "pi",
                Some("/tmp/runner")
            ),
            None
        );
        assert_eq!(default_label("pi", "pi", Some("planner"), "pi"), "@planner");
        assert_eq!(default_label("pi", "pi", None, "pi"), "pi");
    }

    #[test]
    fn shell_titles_keep_raw_live_text_and_ignore_persisted_topics() {
        for (live, expected) in [
            (Some("⠋ /tmp/runner"), Some("⠋ /tmp/runner")),
            (Some("  "), None),
            (None, None),
        ] {
            assert_eq!(
                preferred_title(None, live, Some("Old terminal title"), "shell", None).as_deref(),
                expected
            );
            assert_eq!(
                preferred_title(Some("Build logs"), live, None, "shell", None).as_deref(),
                Some("Build logs")
            );
        }
        assert_eq!(
            default_label("shell", "/bin/zsh", Some("term"), "Shell"),
            "zsh"
        );
        assert_eq!(default_label("shell", "", None, "Shell"), "shell");
    }

    #[test]
    fn copilot_titles_keep_only_the_topic() {
        assert_eq!(provider_title("GitHub Copilot", None), None);
        assert_eq!(provider_title("Copilot", None), None);
        assert_eq!(
            provider_title("Say hello - GitHub Copilot", None).as_deref(),
            Some("Say hello")
        );
        assert_eq!(
            provider_title("Run Shell Command Echo - GitHub Copilot", None).as_deref(),
            Some("Run Shell Command Echo")
        );
    }

    #[test]
    fn antigravity_brand_titles_leave_only_the_conversation_topic() {
        let cwd = Some("/repos/runner");
        for raw in [
            "Antigravity",
            "antigravity",
            "Antigravity CLI",
            "ANTIGRAVITY CLI",
            "agy",
            "AGY",
            "⠋ Antigravity CLI",
            "Antigravity CLI - runner",
            "agy | runner",
        ] {
            assert_eq!(provider_title(raw, cwd), None, "{raw}");
        }
        for (raw, expected) in [
            ("Fix session title", "Fix session title"),
            (
                "Fix Antigravity session title",
                "Fix Antigravity session title",
            ),
            ("Antigravity CLI - Fix session title", "Fix session title"),
            ("修复会话标题 - agy", "修复会话标题"),
        ] {
            assert_eq!(provider_title(raw, cwd).as_deref(), Some(expected), "{raw}");
        }
    }

    #[test]
    fn claude_spinner_frames_leave_the_topic_unchanged() {
        for glyph in ['◐', '◑', '◒', '◓', '✳', '⠂', '⠐'] {
            assert_eq!(
                provider_title(&format!("{glyph} Airplane type"), None).as_deref(),
                Some("Airplane type")
            );
            assert_eq!(provider_title(&format!("{glyph} Claude Code"), None), None);
            assert_eq!(provider_title(&glyph.to_string(), None), None);
        }
    }

    /// pi titles itself `π - <name> - <cwd>` (or the package name instead
    /// of `π`), and `π - <cwd>` while the session has no name, so the app
    /// prefix has to leave like any other runtime's.
    #[test]
    fn pi_app_prefix_leaves_only_the_session_name() {
        let cwd = Some("/repos/runner");
        for raw in ["π", "π - runner", "pi", "pi - runner"] {
            assert_eq!(provider_title(raw, cwd), None, "{raw}");
        }
        assert_eq!(
            provider_title("π - Airplane type", None).as_deref(),
            Some("Airplane type")
        );
        for raw in ["π - Airplane type - runner", "pi - Airplane type - runner"] {
            assert_eq!(
                provider_title(raw, cwd).as_deref(),
                Some("Airplane type"),
                "{raw}"
            );
        }
    }

    #[test]
    fn pi_osc_titles_reject_unbranded_subprocess_titles_and_keep_branded_topics() {
        let cwd = Some(r"C:\Users\jason\runner");
        for raw in [
            "",
            "π",
            "pi",
            "π - ",
            "π - runner",
            "pi - runner",
            "npm view pi-hashline-edit-pro version",
            r"C:\Windows\system32\cmd.exe - npm view pi-hashline-edit-pro version",
            r"C:\Windows\system32\cmd.exe - π - Spoofed topic",
            r"C:\Windows\system32\cmd.exe - pi - Spoofed topic",
            "/bin/sh - npm view pi-hashline-edit-pro version",
            "pi-hashline-edit-pro",
            "pi-hashline-edit-pro - update check",
            "pi | Airplane type",
            "π | Airplane type",
            "Airplane type - π",
            "⠋ π - Spoofed topic - runner",
        ] {
            assert_eq!(osc_provider_title(raw, Runtime::Pi, cwd), None, "{raw}");
        }
        for (raw, expected) in [
            ("π - Airplane type", "Airplane type"),
            ("π - Airplane type - runner", "Airplane type"),
            ("pi - Airplane type - runner", "Airplane type"),
            ("PI - Airplane type - runner", "Airplane type"),
            ("  π - Airplane type - runner  ", "Airplane type"),
            (
                "π - Fix parser - preserve spans - runner",
                "Fix parser - preserve spans",
            ),
            ("π - 汽车讨论 - runner", "汽车讨论"),
        ] {
            assert_eq!(
                osc_provider_title(raw, Runtime::Pi, cwd).as_deref(),
                Some(expected),
                "{raw}"
            );
        }
        assert_eq!(
            osc_provider_title("Discuss cars | runner", Runtime::Trae, cwd).as_deref(),
            Some("Discuss cars")
        );
        assert_eq!(
            osc_provider_title("Discuss cars", Runtime::Codex, cwd).as_deref(),
            Some("Discuss cars")
        );
        assert_eq!(
            osc_provider_title("Discuss cars | runner", Runtime::Codex, cwd).as_deref(),
            Some("Discuss cars")
        );
        assert_eq!(
            osc_provider_title("◐ Airplane type", Runtime::ClaudeCode, cwd).as_deref(),
            Some("Airplane type")
        );
    }

    #[test]
    fn codex_rename_progress_is_dropped_only_from_codex_and_trae_osc_titles() {
        let cwd = Some("/Users/jason/repos/yicheng47");
        for runtime in [Runtime::Codex, Runtime::Trae] {
            for raw in [
                "⠙ renaming... ⠙ | yicheng47",
                "renaming... ⠹ | yicheng47",
                "⠸ renaming... ⠸",
            ] {
                assert_eq!(
                    osc_provider_title(raw, runtime, cwd),
                    None,
                    "{runtime:?} {raw}"
                );
            }
        }
        for (raw, runtime, expected) in [
            ("Renaming", Runtime::Codex, "Renaming"),
            ("Renaming | yicheng47", Runtime::Codex, "Renaming"),
            ("Renaming | yicheng47", Runtime::Trae, "Renaming"),
            (
                "renaming... the parser",
                Runtime::Codex,
                "renaming... the parser",
            ),
            (
                "renaming... the parser | yicheng47",
                Runtime::Codex,
                "renaming... the parser",
            ),
            (
                "renaming... the parser | yicheng47",
                Runtime::Trae,
                "renaming... the parser",
            ),
            ("π - Renaming - yicheng47", Runtime::Pi, "Renaming"),
            (
                "π - Renaming - Files - yicheng47",
                Runtime::Pi,
                "Renaming - Files",
            ),
        ] {
            assert_eq!(
                osc_provider_title(raw, runtime, cwd).as_deref(),
                Some(expected),
                "{raw}"
            );
        }
        assert_eq!(
            provider_title("Renaming", None).as_deref(),
            Some("Renaming")
        );
    }

    #[test]
    fn trae_brand_and_codex_lineage_titles_leave_only_the_topic() {
        let cwd = Some("/repos/runner");
        for raw in [
            "TRAE",
            "trae",
            "TRAE CLI",
            "TRAE CLI 2.0",
            "traecli",
            "TRAECLI",
            "⠋ TRAE CLI 2.0",
            "TRAE CLI 2.0 | runner",
            "traecli - runner",
            "019fa1b9-a133-7841-b4dd-730d376ab1d1 | runner",
            "⠋ 019fa1b9-a133-7841-b4dd-730d376ab1d1 | runner",
        ] {
            assert_eq!(osc_provider_title(raw, Runtime::Trae, cwd), None, "{raw}");
        }
        for (raw, expected) in [
            ("Discuss cars | runner", "Discuss cars"),
            ("⠋ Discuss cars | runner", "Discuss cars"),
            ("TRAE CLI 2.0 | Discuss cars | runner", "Discuss cars"),
            ("traecli - Fix OSC 7501 - runner", "Fix OSC 7501"),
        ] {
            assert_eq!(
                osc_provider_title(raw, Runtime::Trae, cwd).as_deref(),
                Some(expected),
                "{raw}"
            );
        }
    }

    #[test]
    fn grok_status_titles_carry_no_topic() {
        let cwd = Some("/repos/runner");
        for raw in [
            "grok",
            "⠙ - Waiting for response… - grok",
            "⠦ - Responding - grok",
            "⠋ - Running tool - grok",
            "⠋ - Running: Bash - grok",
            "⠋ - Compacting - grok",
            "⠋ - Not responding - grok",
            "Action Required - grok",
        ] {
            assert_eq!(provider_title(raw, cwd), None, "{raw}");
        }
    }

    #[test]
    fn codex_ascii_spinner_frames_leave_the_topic_unchanged() {
        let cwd = Some("/repos/runner");
        for glyph in ['|', '/', '-', '\\', '⠋', '⠙'] {
            assert_eq!(
                provider_title(&format!("{glyph} Discuss cars | runner"), cwd).as_deref(),
                Some("Discuss cars")
            );
            assert_eq!(provider_title(&format!("{glyph} runner"), cwd), None);
            assert_eq!(provider_title(&format!("{glyph} | runner"), cwd), None);
        }
        assert_eq!(provider_title("| ", cwd), None);
        for raw in [
            "⠋ 01a12397-9faf-7cd3-ab0b-dea463107705 | runner",
            "01a12397-9faf-7cd3-ab0b-dea463107705 | runner",
            "01a12397-9faf-7cd3-ab0b-dea463107705",
        ] {
            assert_eq!(provider_title(raw, cwd), None, "{raw}");
        }
        assert_eq!(
            provider_title("-argument handling", cwd).as_deref(),
            Some("-argument handling")
        );
        assert_eq!(provider_title("/repos/runner", cwd), None);
        assert_eq!(provider_title("C:\\repos\\runner", cwd), None);
    }

    /// Codex blinks its Action Required prefix between `[ ! ]` and `[ . ]`
    /// once a second. Whatever we do with one phase we must do with the
    /// other, or the label flickers at Codex's blink rate rather than
    /// holding still.
    #[test]
    fn codex_action_required_blink_phases_agree() {
        let cwd = Some("/Users/jason/repos/yicheng47");
        for suffix in ["", " | yicheng47", " | Discuss cars | yicheng47"] {
            let visible = format!("[ ! ] Action Required{suffix}");
            let hidden = format!("[ . ] Action Required{suffix}");
            assert_eq!(
                provider_title(&visible, cwd),
                provider_title(&hidden, cwd),
                "blink phases disagree for {suffix:?}"
            );
        }
        assert_eq!(provider_title("[ . ] Action Required", cwd), None);
        assert_eq!(
            provider_title("[ . ] Action Required | Discuss cars | yicheng47", cwd).as_deref(),
            Some("Discuss cars")
        );
    }

    #[test]
    fn separates_topics_from_provider_chrome() {
        let cwd = Some("/Users/jason/repos/yicheng47");
        for raw in [
            "yicheng47",
            "⠋ yicheng47",
            "Codex",
            "Thinking…",
            "⠹",
            "",
            "~/repos/runner",
            "C:\\repos\\runner",
            "Codex | working | yicheng47",
            "[ ! ] Action Required | yicheng47",
            "[ . ] Action Required | yicheng47",
            "[   ] Action Required | yicheng47",
            "⚠️ Waiting for approval",
        ] {
            assert_eq!(provider_title(raw, cwd), None, "{raw}");
        }
        for raw in [
            "Discuss cars | yicheng47",
            "⠋ Discuss cars | yicheng47",
            "Codex | Discuss cars | Ready",
            "✳ Discuss cars - yicheng47",
            "Discuss cars ⠹ | yicheng47",
            "[ ! ] Action Required | Discuss cars | yicheng47",
            "[ . ] Action Required | Discuss cars | yicheng47",
            "/Users/jason/repos/yicheng47 | Discuss cars",
        ] {
            assert_eq!(
                provider_title(raw, cwd).as_deref(),
                Some("Discuss cars"),
                "{raw}"
            );
        }
        assert_eq!(
            provider_title("Fix parser - preserve spans", cwd).as_deref(),
            Some("Fix parser - preserve spans")
        );
        assert_eq!(
            provider_title("汽车讨论 | runner", Some("C:\\repos\\runner")).as_deref(),
            Some("汽车讨论")
        );
    }

    #[test]
    fn runtime_specific_decorations_do_not_leak_to_other_runtimes() {
        assert_eq!(
            provider_title_with_decorations("Demo - Fix parser", None, &["Demo"]).as_deref(),
            Some("Fix parser")
        );
        assert_eq!(
            provider_title_with_decorations("Demo", None, &["Demo"]),
            None
        );
        // Same topic text stays intact for shipped runtimes and runtime-agnostic callers.
        assert_eq!(
            osc_provider_title("Demo", Runtime::Codex, None).as_deref(),
            Some("Demo")
        );
        assert_eq!(
            provider_title_for_runtime("Demo", Runtime::Codex, None).as_deref(),
            Some("Demo")
        );
        assert_eq!(
            preferred_title(None, Some("Demo"), None, "codex", None).as_deref(),
            Some("Demo")
        );
        assert_eq!(provider_title("Demo", None).as_deref(), Some("Demo"));
    }

    #[test]
    fn omp_titles_strip_pi_state_separators_and_keep_generated_topics() {
        let cwd = Some("/tmp/omp-probe/work");
        for raw in [
            "π >",
            "π ⠙",
            "π !",
            "π:",
            "π > work",
            "π ⠙ work",
            "π ⠸ work",
            "π ! work",
            "π: work",
            "omp",
            "oh-my-pi",
        ] {
            assert_eq!(osc_provider_title(raw, Runtime::Omp, cwd), None, "{raw}");
            assert_eq!(
                preferred_title(None, Some(raw), None, "omp", cwd),
                None,
                "{raw}"
            );
        }
        let expected = "🥭 MANGO: Write probe file, echo bash, keep secret";
        for raw in [
            "π > 🥭 MANGO: Write probe file, echo bash, keep secret",
            "π ⠙ 🥭 MANGO: Write probe file, echo bash, keep secret",
            "π ⠸ 🥭 MANGO: Write probe file, echo bash, keep secret",
            "π ! 🥭 MANGO: Write probe file, echo bash, keep secret",
            "π : 🥭 MANGO: Write probe file, echo bash, keep secret",
            "π: 🥭 MANGO: Write probe file, echo bash, keep secret",
            "π ◔ 🥭 MANGO: Write probe file, echo bash, keep secret",
        ] {
            assert_eq!(
                osc_provider_title(raw, Runtime::Omp, cwd).as_deref(),
                Some(expected),
                "{raw}"
            );
            assert_eq!(
                preferred_title(None, Some(raw), None, "omp", cwd).as_deref(),
                Some(expected),
                "{raw}"
            );
        }
        // Non-omp runtimes keep literal `π > ...` titles untouched.
        assert_eq!(
            osc_provider_title("π > 3", Runtime::Codex, cwd).as_deref(),
            Some("π > 3")
        );
    }

    #[test]
    fn codex_titles_without_project_name_drop_chrome_and_truncated_project_labels() {
        let nested_cwd = Some("/tmp/demo/api");
        let long_cwd = Some("/tmp/very-long-project-name-exceeding-limit/api");
        for raw in [
            "",
            "⠋",
            "⠙",
            "Starting",
            "019fa1b9-a133-7841-b4dd-730d376ab1d1",
            "⠋ 019fa1b9-a133-7841-b4dd-730d376ab1d1",
            "⠙ renaming... ⠙",
            "renaming... ⠸",
            "[ ! ] Action Required",
            "[ . ] Action Required",
            "[ ! ] Action Required | api",
            "api",
        ] {
            assert_eq!(
                osc_provider_title(raw, Runtime::Codex, nested_cwd),
                None,
                "{raw:?}"
            );
        }
        for (raw, expected) in [
            ("Review", "Review"),
            ("⠋ Review", "Review"),
            ("[ ! ] Action Required | Review", "Review"),
            ("[ . ] Action Required | Review", "Review"),
            ("Review | auth", "Review | auth"),
            ("⠋ Review | auth", "Review | auth"),
            ("Review | api", "Review"),
            ("⠋ Review | api", "Review"),
            ("[ ! ] Action Required | Review | api", "Review"),
            ("api | Review", "Review"),
            ("api - Review", "Review"),
            ("Review | api | demo", "Review | api | demo"),
            ("Review | demo", "Review | demo"),
            ("demo", "demo"),
        ] {
            assert_eq!(
                osc_provider_title(raw, Runtime::Codex, nested_cwd).as_deref(),
                Some(expected),
                "{raw:?}"
            );
            assert_eq!(
                provider_title_for_runtime(raw, Runtime::Codex, nested_cwd).as_deref(),
                Some(expected),
                "{raw:?}"
            );
        }

        // Truncated project labels are ignored for Codex only.
        for raw in [
            "very-long-project-nam...",
            "⠋ very-long-project-nam...",
            "[ ! ] Action Required | very-long-project-nam...",
            "very-long-project-name…",
        ] {
            assert_eq!(
                osc_provider_title(raw, Runtime::Codex, long_cwd),
                None,
                "{raw:?}"
            );
            assert_eq!(
                provider_title_for_runtime(raw, Runtime::Codex, long_cwd),
                None,
                "{raw:?}"
            );
        }
        // Non-Codex runtimes do not drop Codex's truncated project labels.
        assert_eq!(
            osc_provider_title("very-long-project-nam...", Runtime::Trae, long_cwd).as_deref(),
            Some("very-long-project-nam...")
        );
        assert_eq!(
            osc_provider_title("very-long-project-nam...", Runtime::ClaudeCode, long_cwd)
                .as_deref(),
            Some("very-long-project-nam...")
        );
        // Short ellipsis labels are not treated as truncated project names.
        assert_eq!(
            osc_provider_title("very-long...", Runtime::Codex, long_cwd).as_deref(),
            Some("very-long...")
        );
    }

    #[test]
    fn legacy_codex_project_suffix_matching_handles_nested_and_truncated_projects_without_overmatching(
    ) {
        // Nested working directories (Unix, macOS /private/tmp, Windows, extended Windows).
        for cwd in [
            "/tmp/demo/api",
            "/private/tmp/demo/api",
            "/Users/jason/repos/demo/packages/api",
            r"C:\Users\jason\repos\demo\api",
            r"\\?\C:\repos\demo\api",
        ] {
            assert!(has_legacy_codex_project_suffix("Review | demo", Some(cwd)));
            assert_eq!(
                classify_legacy_codex_title("Review | demo", "demo", Some(cwd)),
                Some(CodexLegacyTitleMatch::IgnoreProjectReplay),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | demo", "Review", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | api | demo", "demo", Some(cwd)),
                Some(CodexLegacyTitleMatch::IgnoreProjectReplay),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | api | demo", "Review | api", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | api", "Review", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | auth | demo", "Review | auth", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | api | demo", "Review", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review - api | demo", "Review", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            // Meaningful separators and arbitrary prefixes must NOT match.
            assert_eq!(
                classify_legacy_codex_title("Review | auth", "Review", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | auth", "auth", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | auth | demo", "Review", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | demo | demo", "Review", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review - demo", "Review", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review PR 12", "Review", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | demo", "", Some(cwd)),
                None,
                "{cwd}"
            );
        }

        // Long project names truncated by Codex (at repo root and nested).
        for cwd in [
            "/tmp/very-long-project-name-exceeding-limit",
            "/tmp/very-long-project-name-exceeding-limit/api",
            r"C:\repos\very-long-project-name-exceeding-limit\api",
        ] {
            assert_eq!(
                classify_legacy_codex_title(
                    "Review | very-long-project-nam...",
                    "very-long-project-nam...",
                    Some(cwd)
                ),
                Some(CodexLegacyTitleMatch::IgnoreProjectReplay),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title(
                    "Review | very-long-project-nam...",
                    "Review",
                    Some(cwd)
                ),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title(
                    "Review | very-long-project-name…",
                    "Review",
                    Some(cwd)
                ),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title(
                    "Review | auth | very-long-project-nam...",
                    "Review | auth",
                    Some(cwd)
                ),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            // Too-short prefix or unrelated truncated suffix must NOT match.
            assert_eq!(
                classify_legacy_codex_title("Review | very-long...", "Review", Some(cwd)),
                None,
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title(
                    "Review | another-long-project-...",
                    "Review",
                    Some(cwd)
                ),
                None,
                "{cwd}"
            );
        }

        // Leading OS container roots do not match as strict ancestors, while a
        // basename or a real deeper repo with the same name still matches.
        assert_eq!(
            classify_legacy_codex_title("Review | tmp", "Review", Some("/tmp/demo/api")),
            None
        );
        assert_eq!(
            classify_legacy_codex_title(
                "Review | private",
                "Review",
                Some("/private/tmp/demo/api")
            ),
            None
        );
        assert_eq!(
            classify_legacy_codex_title("Review | tmp", "Review", Some("/private/tmp/demo/api")),
            None
        );
        assert_eq!(
            classify_legacy_codex_title(
                "Review | Users",
                "Review",
                Some("/Users/jason/repos/demo/api")
            ),
            None
        );
        assert_eq!(
            classify_legacy_codex_title("Review | tmp", "Review", Some("/tmp")),
            Some(CodexLegacyTitleMatch::NormalizeSuffix)
        );
        for cwd in ["/tmp/home/api", "/private/tmp/home/api"] {
            assert_eq!(
                classify_legacy_codex_title("Review | home", "Review", Some(cwd)),
                Some(CodexLegacyTitleMatch::NormalizeSuffix),
                "{cwd}"
            );
            assert_eq!(
                classify_legacy_codex_title("Review | home", "home", Some(cwd)),
                Some(CodexLegacyTitleMatch::IgnoreProjectReplay),
                "{cwd}"
            );
        }
        assert_eq!(
            classify_legacy_codex_title(
                "Review | users",
                "Review",
                Some("/Users/jason/repos/users/api")
            ),
            Some(CodexLegacyTitleMatch::NormalizeSuffix)
        );
        assert_eq!(
            classify_legacy_codex_title("Review | demo", "Review", None),
            None
        );
    }
}
