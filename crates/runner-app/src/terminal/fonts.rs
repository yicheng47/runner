#[cfg(any(windows, test))]
use std::borrow::Borrow;
#[cfg(any(windows, test))]
use std::collections::HashMap;
#[cfg(any(windows, test))]
use std::sync::OnceLock;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

use gpui::{font, px, App, AppContext, Context, Entity, Global, Task, TextSystem};
#[cfg(any(windows, test))]
use gpui::{FontId, GlyphId, LineLayout};
#[cfg(windows)]
use gpui::{Pixels, SharedString, TextRun, WindowTextSystem};

pub(crate) const BUNDLED_FONT: &str = "JetBrainsMono Nerd Font Mono";

#[cfg(any(windows, test))]
const FALLBACK_CACHE_CAPACITY: usize = 4_096;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FallbackChoice {
    Primary,
    Bundled,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeCoverage {
    Covered,
    Emoji,
    Missing,
}

#[cfg(any(windows, test))]
struct FallbackDecisionCache {
    entries: HashMap<FontId, HashMap<Box<str>, FallbackChoice>>,
    len: usize,
    capacity: usize,
}

#[cfg(any(windows, test))]
impl Default for FallbackDecisionCache {
    fn default() -> Self {
        Self::new(FALLBACK_CACHE_CAPACITY)
    }
}

#[cfg(any(windows, test))]
impl FallbackDecisionCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            len: 0,
            capacity,
        }
    }

    fn get(&self, font_id: FontId, grapheme: &str) -> Option<FallbackChoice> {
        self.entries
            .get(&font_id)
            .and_then(|by_grapheme| by_grapheme.get(grapheme))
            .copied()
    }

    fn insert(&mut self, font_id: FontId, grapheme: &str, choice: FallbackChoice) {
        if self.capacity == 0 {
            return;
        }
        if let Some(existing) = self
            .entries
            .get_mut(&font_id)
            .and_then(|by_grapheme| by_grapheme.get_mut(grapheme))
        {
            *existing = choice;
            return;
        }
        if self.len >= self.capacity {
            self.entries.clear();
            self.len = 0;
        }
        self.entries
            .entry(font_id)
            .or_default()
            .insert(grapheme.into(), choice);
        self.len += 1;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.len
    }

    #[cfg(all(test, windows))]
    fn clear(&mut self) {
        self.entries.clear();
        self.len = 0;
    }
}

#[derive(Default)]
pub(crate) struct FontFamilies {
    pub(crate) all: Vec<String>,
    pub(crate) monospace: Vec<String>,
}

pub(crate) struct FontFamilyCache {
    pub(crate) families: Option<FontFamilies>,
    _task: Task<()>,
}

struct GlobalFontFamilyCache(Entity<FontFamilyCache>);
impl Global for GlobalFontFamilyCache {}

impl FontFamilyCache {
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(cache) = cx.try_global::<GlobalFontFamilyCache>() {
            return cache.0.clone();
        }
        let cache = cx.new(|cx: &mut Context<Self>| {
            let text_system = cx.text_system().clone();
            let load = cx.background_spawn(async move {
                let all = text_system.all_font_names();
                let monospace = all
                    .iter()
                    .filter(|name| name.as_str() != BUNDLED_FONT)
                    .filter(|name| is_monospace(&text_system, name))
                    .cloned()
                    .collect();
                FontFamilies { all, monospace }
            });
            Self {
                families: None,
                _task: cx.spawn(async move |cache, cx| {
                    let families = load.await;
                    let _ = cache.update(cx, |cache, cx| {
                        cache.families = Some(families);
                        cx.notify();
                        cx.refresh_windows();
                    });
                }),
            }
        });
        cx.set_global(GlobalFontFamilyCache(cache.clone()));
        cache
    }

    pub(crate) fn loaded(cx: &App) -> Option<&FontFamilies> {
        cx.try_global::<GlobalFontFamilyCache>()?
            .0
            .read(cx)
            .families
            .as_ref()
    }

    #[cfg(test)]
    pub(crate) fn set_for_test(families: Option<FontFamilies>, cx: &mut App) -> Entity<Self> {
        if let Some(cache) = cx
            .try_global::<GlobalFontFamilyCache>()
            .map(|global| global.0.clone())
        {
            cache.update(cx, |cache, cx| {
                cache.families = families;
                cache._task = Task::ready(());
                cx.notify();
                cx.refresh_windows();
            });
            return cache;
        }
        let cache = cx.new(|_| Self {
            families,
            _task: Task::ready(()),
        });
        cx.set_global(GlobalFontFamilyCache(cache.clone()));
        cache
    }
}

/// GPUI loads the bundled faces from memory, but CoreText resolves a font's
/// fallbacks by family name, so the faces must also be registered with
/// CoreText before the bundled icons can fill in for another font.
#[cfg(target_os = "macos")]
pub(crate) fn register_bundled_font_for_fallback() {
    use core_foundation::base::TCFType;
    use core_foundation::data::{CFData, CFDataRef};
    use std::ffi::c_void;
    use std::sync::Arc;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDataProviderCreateWithCFData(data: CFDataRef) -> *const c_void;
        fn CGDataProviderRelease(provider: *const c_void);
        fn CGFontCreateWithDataProvider(provider: *const c_void) -> *const c_void;
        fn CGFontRelease(font: *const c_void);
    }
    // Deprecated in favour of descriptor registration, which does not make
    // in-memory faces matchable by family name.
    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterGraphicsFont(font: *const c_void, error: *mut c_void) -> bool;
    }

    for bytes in crate::assets::JETBRAINS_MONO_FONTS {
        let data = CFData::from_arc(Arc::new(bytes));
        unsafe {
            let provider = CGDataProviderCreateWithCFData(data.as_concrete_TypeRef());
            if provider.is_null() {
                continue;
            }
            let font = CGFontCreateWithDataProvider(provider);
            CGDataProviderRelease(provider);
            if font.is_null() {
                continue;
            }
            CTFontManagerRegisterGraphicsFont(font, std::ptr::null_mut());
            CGFontRelease(font);
        }
    }
}

fn is_monospace(text_system: &TextSystem, family: &str) -> bool {
    let id = text_system.resolve_font(&font(family.to_owned()));
    matching_advances(|ch| {
        text_system
            .advance(id, px(16.), ch)
            .ok()
            .map(|size| f32::from(size.width))
    })
}

fn matching_advances(advance: impl Fn(char) -> Option<f32>) -> bool {
    match ['i', 'W', 'm'].map(advance) {
        [Some(i), Some(w), Some(m)] => i > 0. && (i - w).abs() < 0.01 && (i - m).abs() < 0.01,
        _ => false,
    }
}

#[cfg(any(windows, test))]
fn bundled_face() -> &'static ttf_parser::Face<'static> {
    static BUNDLED_FACE: OnceLock<ttf_parser::Face<'static>> = OnceLock::new();
    BUNDLED_FACE.get_or_init(|| {
        ttf_parser::Face::parse(crate::assets::JETBRAINS_MONO_FONTS[0], 0)
            .expect("bundled JetBrains Mono font must be valid")
    })
}

#[cfg(any(windows, test))]
fn is_ignored_cmap_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' | '\u{200d}'
    )
}

/// Returns `true` when `grapheme` is eligible for `BUNDLED_FONT` fallback and
/// every non-selector, non-ZWJ codepoint is mapped in `BUNDLED_FONT`'s cmap.
#[cfg(any(windows, test))]
pub(crate) fn bundled_cmap_covers(grapheme: &str) -> bool {
    if grapheme.contains('\u{fe0f}') {
        return false;
    }
    let face = bundled_face();
    let mut has_codepoint = false;
    for ch in grapheme.chars() {
        if is_ignored_cmap_char(ch) {
            continue;
        }
        has_codepoint = true;
        if !face.glyph_index(ch).is_some_and(|id| id.0 != 0) {
            return false;
        }
    }
    has_codepoint
}

#[cfg(any(windows, test))]
pub(crate) fn bundled_variant_of(base: &gpui::Font) -> gpui::Font {
    let mut bundled = base.clone();
    bundled.family = BUNDLED_FONT.into();
    bundled
}

#[cfg(any(windows, test))]
fn inspect_probe_layout(layout: &LineLayout) -> ProbeCoverage {
    let mut m_font_id = None;
    let mut has_base_glyph = false;
    let mut base_covered = true;

    for run in &layout.runs {
        for glyph in &run.glyphs {
            if glyph.index == 0 {
                if m_font_id.is_none() && glyph.id != GlyphId(0) {
                    m_font_id = Some(run.font_id);
                }
            } else {
                if glyph.is_emoji {
                    return ProbeCoverage::Emoji;
                }
                if glyph.index == 1 {
                    has_base_glyph = true;
                    if glyph.id == GlyphId(0) {
                        base_covered = false;
                    }
                }
            }
        }
    }

    let Some(m_font_id) = m_font_id else {
        return ProbeCoverage::Missing;
    };
    if !has_base_glyph || !base_covered {
        return ProbeCoverage::Missing;
    }

    for run in &layout.runs {
        for glyph in &run.glyphs {
            if glyph.index == 1 && run.font_id != m_font_id {
                return ProbeCoverage::Missing;
            }
        }
    }

    ProbeCoverage::Covered
}

#[cfg(any(windows, test))]
fn decide_fallback<L: Borrow<LineLayout>>(
    primary_layout: &LineLayout,
    probe_bundled: impl FnOnce() -> L,
) -> FallbackChoice {
    match inspect_probe_layout(primary_layout) {
        ProbeCoverage::Covered | ProbeCoverage::Emoji => FallbackChoice::Primary,
        ProbeCoverage::Missing => match inspect_probe_layout(probe_bundled().borrow()) {
            ProbeCoverage::Covered => FallbackChoice::Bundled,
            ProbeCoverage::Emoji | ProbeCoverage::Missing => FallbackChoice::Primary,
        },
    }
}

#[cfg(windows)]
static FALLBACK_DECISION_CACHE: OnceLock<Mutex<FallbackDecisionCache>> = OnceLock::new();

#[cfg(windows)]
fn fallback_decision_cache() -> &'static Mutex<FallbackDecisionCache> {
    FALLBACK_DECISION_CACHE.get_or_init(|| Mutex::new(FallbackDecisionCache::default()))
}

#[cfg(windows)]
fn probe_layout(
    text_system: &WindowTextSystem,
    font: &gpui::Font,
    font_size: Pixels,
    probe_text: SharedString,
) -> Arc<LineLayout> {
    let run = TextRun {
        len: probe_text.len(),
        font: font.clone(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    text_system.layout_line(probe_text, font_size, &[run], None)
}

/// On Windows, `gpui_platform_windows` `DirectWriteState::generate_font_fallbacks`
/// (`direct_write.rs`) resolves fallback families strictly against the system
/// font collection and passes `None` to `IDWriteFontFallbackBuilder::AddMapping`,
/// so bundled `BUNDLED_FONT` (loaded in `custom_font_collection`) is silently
/// dropped from fallback chains (#1154). Probe `"M" + grapheme` and fall back
/// to `BUNDLED_FONT` when the primary face does not cover the base glyph(s) and
/// `BUNDLED_FONT` does.
#[cfg(windows)]
pub(crate) fn terminal_cell_fallback_choice(
    text_system: &WindowTextSystem,
    requested_font: &gpui::Font,
    font_size: Pixels,
    grapheme: &str,
) -> FallbackChoice {
    if requested_font.family.as_ref() == BUNDLED_FONT
        || grapheme.is_ascii()
        || !bundled_cmap_covers(grapheme)
    {
        return FallbackChoice::Primary;
    }

    let font_id = text_system.resolve_font(requested_font);
    if let Some(choice) = fallback_decision_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(font_id, grapheme)
    {
        return choice;
    }

    let probe_text = SharedString::from(format!("M{grapheme}"));
    let primary_layout = probe_layout(text_system, requested_font, font_size, probe_text.clone());
    let choice = decide_fallback(&primary_layout, || {
        let bundled_font = bundled_variant_of(requested_font);
        probe_layout(text_system, &bundled_font, font_size, probe_text)
    });

    fallback_decision_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(font_id, grapheme, choice);
    choice
}

#[cfg(windows)]
pub(crate) fn resolve_terminal_cell_font(
    text_system: &WindowTextSystem,
    requested_font: gpui::Font,
    font_size: Pixels,
    grapheme: &str,
) -> gpui::Font {
    match terminal_cell_fallback_choice(text_system, &requested_font, font_size, grapheme) {
        FallbackChoice::Primary => requested_font,
        FallbackChoice::Bundled => bundled_variant_of(&requested_font),
    }
}

#[cfg(test)]
mod fallback_tests {
    use std::cell::Cell;

    use gpui::{
        font, point, px, FontFallbacks, FontId, FontStyle, FontWeight, GlyphId, LineLayout,
        ShapedGlyph, ShapedGlyphs, ShapedRun,
    };

    use super::{
        bundled_cmap_covers, bundled_variant_of, decide_fallback, FallbackChoice,
        FallbackDecisionCache, BUNDLED_FONT, FALLBACK_CACHE_CAPACITY,
    };

    fn glyph(index: usize, id: u32, is_emoji: bool) -> ShapedGlyph {
        ShapedGlyph {
            id: GlyphId(id),
            position: point(px(0.), px(0.)),
            index,
            is_emoji,
        }
    }

    fn layout_with_runs(runs: Vec<(usize, Vec<ShapedGlyph>)>) -> LineLayout {
        LineLayout {
            font_size: px(14.),
            runs: runs
                .into_iter()
                .map(|(font_id, glyphs)| ShapedRun {
                    font_id: FontId(font_id),
                    glyphs: ShapedGlyphs::from_vec(glyphs),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn covered_bundled_layout() -> LineLayout {
        layout_with_runs(vec![(50, vec![glyph(0, 45, false), glyph(1, 900, false)])])
    }

    #[test]
    fn bundled_cmap_covers_nerd_font_icons_and_text_presentation() {
        assert!(bundled_cmap_covers("\u{e0b0}"));
        assert!(bundled_cmap_covers("\u{f07c}"));
        assert!(bundled_cmap_covers("\u{f418}"));
        assert!(bundled_cmap_covers("\u{f0001}"));
        assert!(bundled_cmap_covers("⚠\u{fe0e}"));
        assert!(bundled_cmap_covers("\u{f07c}\u{fe0e}"));
        assert!(bundled_cmap_covers("e\u{0301}"));
    }

    #[test]
    fn bundled_cmap_rejects_cjk_emoji_selectors_and_unmapped_pua() {
        assert!(!bundled_cmap_covers("中"));
        assert!(!bundled_cmap_covers("漢"));
        assert!(!bundled_cmap_covers("，"));
        assert!(!bundled_cmap_covers("。"));
        assert!(!bundled_cmap_covers("！"));
        assert!(!bundled_cmap_covers("《"));
        assert!(!bundled_cmap_covers("》"));
        assert!(!bundled_cmap_covers("【"));
        assert!(!bundled_cmap_covers("】"));
        assert!(!bundled_cmap_covers("⚠\u{fe0f}"));
        assert!(!bundled_cmap_covers("\u{f07c}\u{fe0f}"));
        assert!(!bundled_cmap_covers("🚀"));
        assert!(!bundled_cmap_covers(""));
        assert!(!bundled_cmap_covers("\u{fe0e}"));
        assert!(!bundled_cmap_covers("\u{fe0f}"));
        assert!(!bundled_cmap_covers("\u{200d}"));
        assert!(!bundled_cmap_covers("\u{e0100}"));
        assert!(!bundled_cmap_covers("\u{f8ff}"));
        assert!(!bundled_cmap_covers("\u{f8fe}"));
        assert!(!bundled_cmap_covers("e\u{f8ff}"));
    }

    #[test]
    fn decide_fallback_keeps_primary_when_base_matches_m_font_id() {
        let primary = layout_with_runs(vec![(1, vec![glyph(0, 45, false), glyph(1, 200, false)])]);
        let probed_bundled = Cell::new(false);
        let choice = decide_fallback(&primary, || {
            probed_bundled.set(true);
            covered_bundled_layout()
        });
        assert_eq!(choice, FallbackChoice::Primary);
        assert!(!probed_bundled.get());
    }

    #[test]
    fn decide_fallback_switches_to_bundled_when_primary_returns_notdef() {
        let primary = layout_with_runs(vec![(1, vec![glyph(0, 45, false), glyph(1, 0, false)])]);
        let choice = decide_fallback(&primary, covered_bundled_layout);
        assert_eq!(choice, FallbackChoice::Bundled);
    }

    #[test]
    fn decide_fallback_switches_to_bundled_when_primary_falls_back_to_system_font() {
        let primary = layout_with_runs(vec![
            (1, vec![glyph(0, 45, false)]),
            (7, vec![glyph(1, 512, false)]),
        ]);
        let choice = decide_fallback(&primary, covered_bundled_layout);
        assert_eq!(choice, FallbackChoice::Bundled);
    }

    #[test]
    fn decide_fallback_keeps_primary_when_bundled_also_misses() {
        let primary = layout_with_runs(vec![
            (1, vec![glyph(0, 45, false)]),
            (7, vec![glyph(1, 512, false)]),
        ]);
        let bundled_missing =
            layout_with_runs(vec![(50, vec![glyph(0, 45, false), glyph(1, 0, false)])]);
        assert_eq!(
            decide_fallback(&primary, || bundled_missing),
            FallbackChoice::Primary
        );
    }

    #[test]
    fn decide_fallback_keeps_primary_for_variable_font_unknown_font_id_matching_m() {
        let primary = layout_with_runs(vec![
            (999, vec![glyph(0, 45, false)]),
            (999, vec![glyph(1, 812, false)]),
        ]);
        let probed_bundled = Cell::new(false);
        let choice = decide_fallback(&primary, || {
            probed_bundled.set(true);
            covered_bundled_layout()
        });
        assert_eq!(choice, FallbackChoice::Primary);
        assert!(!probed_bundled.get());
    }

    #[test]
    fn decide_fallback_keeps_primary_when_trailing_variation_selector_splits_runs() {
        let primary = layout_with_runs(vec![
            (1, vec![glyph(0, 45, false), glyph(1, 310, false)]),
            (5, vec![glyph(4, 0, false)]),
        ]);
        let probed_bundled = Cell::new(false);
        let choice = decide_fallback(&primary, || {
            probed_bundled.set(true);
            covered_bundled_layout()
        });
        assert_eq!(choice, FallbackChoice::Primary);
        assert!(!probed_bundled.get());
    }

    #[test]
    fn decide_fallback_never_overrides_emoji_glyphs() {
        let fallback_emoji = layout_with_runs(vec![
            (1, vec![glyph(0, 45, false)]),
            (8, vec![glyph(1, 123, true)]),
        ]);
        let probed_bundled = Cell::new(false);
        assert_eq!(
            decide_fallback(&fallback_emoji, || {
                probed_bundled.set(true);
                covered_bundled_layout()
            }),
            FallbackChoice::Primary
        );
        assert!(!probed_bundled.get());

        let trailing_emoji = layout_with_runs(vec![
            (1, vec![glyph(0, 45, false), glyph(1, 310, false)]),
            (8, vec![glyph(4, 123, true)]),
        ]);
        assert_eq!(
            decide_fallback(&trailing_emoji, covered_bundled_layout),
            FallbackChoice::Primary
        );
    }

    #[test]
    fn bundled_variant_preserves_style_weight_and_fallbacks() {
        let mut base = font("Consolas").bold().italic();
        base.fallbacks = Some(FontFallbacks::from_fonts(vec![
            BUNDLED_FONT.to_owned(),
            "Microsoft YaHei".to_owned(),
            "Segoe UI Symbol".to_owned(),
        ]));
        let bundled = bundled_variant_of(&base);
        assert_eq!(bundled.family.as_ref(), BUNDLED_FONT);
        assert_eq!(bundled.weight, FontWeight::BOLD);
        assert_eq!(bundled.style, FontStyle::Italic);
        assert_eq!(bundled.features, base.features);
        assert_eq!(bundled.fallbacks, base.fallbacks);
    }

    #[test]
    fn fallback_decision_cache_evicts_cleanly_past_capacity() {
        assert_eq!(
            FallbackDecisionCache::default().capacity,
            FALLBACK_CACHE_CAPACITY
        );
        let mut cache = FallbackDecisionCache::new(3);
        cache.insert(FontId(1), "\u{e0b0}", FallbackChoice::Bundled);
        cache.insert(FontId(1), "\u{f07c}", FallbackChoice::Bundled);
        cache.insert(FontId(2), "\u{f07c}", FallbackChoice::Primary);
        assert_eq!(cache.len(), 3);
        assert_eq!(
            cache.get(FontId(1), "\u{e0b0}"),
            Some(FallbackChoice::Bundled)
        );
        assert_eq!(
            cache.get(FontId(2), "\u{f07c}"),
            Some(FallbackChoice::Primary)
        );

        // Updating an existing entry at capacity does not evict.
        cache.insert(FontId(2), "\u{f07c}", FallbackChoice::Bundled);
        assert_eq!(cache.len(), 3);
        assert_eq!(
            cache.get(FontId(2), "\u{f07c}"),
            Some(FallbackChoice::Bundled)
        );

        // Inserting a new entry past capacity clears and stores only the new entry.
        cache.insert(FontId(3), "\u{f418}", FallbackChoice::Bundled);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(FontId(1), "\u{e0b0}"), None);
        assert_eq!(
            cache.get(FontId(3), "\u{f418}"),
            Some(FallbackChoice::Bundled)
        );
    }
}

#[cfg(all(test, windows))]
mod windows_fallback_tests {
    use std::borrow::Cow;
    use std::sync::Arc;

    use gpui::{font, px, FontFallbacks, GlyphId, Platform, TextSystem, WindowTextSystem};

    use super::{
        fallback_decision_cache, inspect_probe_layout, probe_layout, resolve_terminal_cell_font,
        terminal_cell_fallback_choice, FallbackChoice, ProbeCoverage, BUNDLED_FONT,
    };

    fn terminal_font(family: &str, with_symbol_fallback: bool) -> gpui::Font {
        let mut families: Vec<String> = std::iter::once(BUNDLED_FONT)
            .chain(
                runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                    .iter()
                    .copied(),
            )
            .map(str::to_owned)
            .collect();
        if with_symbol_fallback {
            families.extend(
                runner_app::platform_fonts::TERMINAL_SYMBOL_FALLBACKS
                    .iter()
                    .map(|family| (*family).to_owned()),
            );
        }
        let mut font = font(family.to_owned());
        font.fallbacks = Some(FontFallbacks::from_fonts(families));
        font
    }

    #[test]
    fn directwrite_resolves_bundled_nerd_font_icons_for_installed_windows_fonts() {
        std::thread::spawn(|| {
            fallback_decision_cache()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();

            let platform =
                gpui_platform_windows::WindowsPlatform::new(false).expect("windowed WindowsPlatform");
            let text_system = Arc::new(TextSystem::new(platform.text_system()));
            text_system
                .add_fonts(
                    crate::assets::JETBRAINS_MONO_FONTS
                        .into_iter()
                        .map(Cow::Borrowed)
                        .collect(),
                )
                .expect("bundled JetBrains Mono fonts must load");
            let window_text_system = WindowTextSystem::new(Arc::clone(&text_system));
            let font_size = px(14.);

            let consolas = terminal_font("Consolas", false);
            let consolas_symbol = terminal_font("Consolas", true);
            let consolas_bold = consolas_symbol.clone().bold();
            let consolas_italic = consolas_symbol.clone().italic();

            for icon in ["\u{e0b0}", "\u{f07c}", "\u{f418}"] {
                for requested in [&consolas, &consolas_symbol, &consolas_bold, &consolas_italic] {
                    assert_eq!(
                        terminal_cell_fallback_choice(
                            &window_text_system,
                            requested,
                            font_size,
                            icon,
                        ),
                        FallbackChoice::Bundled,
                        "expected {icon:?} under {:?} to fall back to bundled font",
                        requested.family
                    );
                    // Second call hits the decision cache.
                    assert_eq!(
                        terminal_cell_fallback_choice(
                            &window_text_system,
                            requested,
                            font_size,
                            icon,
                        ),
                        FallbackChoice::Bundled,
                    );
                }

                let resolved = resolve_terminal_cell_font(
                    &window_text_system,
                    consolas_symbol.clone(),
                    font_size,
                    icon,
                );
                assert_eq!(resolved.family.as_ref(), BUNDLED_FONT);
                let layout = probe_layout(
                    &window_text_system,
                    &resolved,
                    font_size,
                    format!("M{icon}").into(),
                );
                assert_eq!(inspect_probe_layout(&layout), ProbeCoverage::Covered);
                assert!(
                    layout.runs.iter().flat_map(|run| &run.glyphs).any(|glyph| {
                        glyph.index == 1 && glyph.id != GlyphId(0) && !glyph.is_emoji
                    }),
                    "expected non-zero bundled glyph for {icon:?}"
                );
            }

            // ASCII, CJK, emoji, and symbols outside bundled cmap stay Primary.
            for kept in ["A", "M", "中", "漢", "⚠\u{fe0f}", "🚀", "\u{23fa}"] {
                assert_eq!(
                    terminal_cell_fallback_choice(
                        &window_text_system,
                        &consolas_symbol,
                        font_size,
                        kept,
                    ),
                    FallbackChoice::Primary,
                    "expected {kept:?} under Consolas to stay Primary"
                );
            }

            // Bundled primary font never triggers fallback overrides.
            let bundled = terminal_font(BUNDLED_FONT, true);
            assert_eq!(
                terminal_cell_fallback_choice(
                    &window_text_system,
                    &bundled,
                    font_size,
                    "\u{f07c}",
                ),
                FallbackChoice::Primary
            );

            // Adding an explicit CJK fallback ahead of the bundled font must
            // preserve Windows bundled icon fallback while keeping Han and
            // Chinese punctuation on Primary so DirectWrite resolves the CJK
            // cascade.
            let mut consolas_cjk = font("Consolas");
            consolas_cjk.fallbacks = Some(FontFallbacks::from_fonts(
                std::iter::once("SimSun")
                    .chain(std::iter::once(BUNDLED_FONT))
                    .chain(
                        runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                            .iter()
                            .copied(),
                    )
                    .chain(
                        runner_app::platform_fonts::TERMINAL_SYMBOL_FALLBACKS
                            .iter()
                            .copied(),
                    )
                    .map(str::to_owned)
                    .collect(),
            ));
            for icon in ["\u{e0b0}", "\u{f07c}", "\u{f418}"] {
                assert_eq!(
                    terminal_cell_fallback_choice(
                        &window_text_system,
                        &consolas_cjk,
                        font_size,
                        icon,
                    ),
                    FallbackChoice::Bundled,
                    "expected {icon:?} with CJK fallback chain to still fall back to bundled font"
                );
            }
            for kept in ["中", "漢", "，", "。"] {
                assert_eq!(
                    terminal_cell_fallback_choice(
                        &window_text_system,
                        &consolas_cjk,
                        font_size,
                        kept,
                    ),
                    FallbackChoice::Primary,
                    "expected {kept:?} with CJK fallback chain to stay Primary"
                );
            }

            // Variable font check when Cascadia Code is installed on this Windows host.
            if text_system
                .all_font_names()
                .iter()
                .any(|name| name == "Cascadia Code")
            {
                let cascadia = terminal_font("Cascadia Code", true);
                for icon in ["\u{e0b0}", "\u{f07c}", "\u{f418}"] {
                    assert_eq!(
                        terminal_cell_fallback_choice(
                            &window_text_system,
                            &cascadia,
                            font_size,
                            icon,
                        ),
                        FallbackChoice::Bundled,
                        "expected {icon:?} under Cascadia Code to fall back to bundled font"
                    );
                }
                // Cascadia Code natively covers non-ASCII symbols/letters via a
                // variable-font named instance; those must stay Primary.
                for native in ["\u{2192}", "\u{03bb}", "\u{00e9}"] {
                    assert_eq!(
                        terminal_cell_fallback_choice(
                            &window_text_system,
                            &cascadia,
                            font_size,
                            native,
                        ),
                        FallbackChoice::Primary,
                        "expected native Cascadia Code glyph {native:?} to stay Primary"
                    );
                }
            }
        })
        .join()
        .expect("DirectWrite fallback test thread panicked");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use font_kit::font::Font;
    use std::sync::Arc;

    #[test]
    fn monospace_filter_checks_real_glyph_advances() {
        let bundled =
            Font::from_bytes(Arc::new(crate::assets::JETBRAINS_MONO_FONTS[0].to_vec()), 0).unwrap();
        let inter = Font::from_bytes(Arc::new(crate::assets::INTER_FONTS[0].to_vec()), 0).unwrap();
        let accepts = |font: &Font| {
            matching_advances(|ch| {
                font.advance(font.glyph_for_char(ch)?)
                    .ok()
                    .map(|advance| advance.x())
            })
        };
        assert!(accepts(&bundled));
        assert!(!accepts(&inter));
    }

    #[test]
    fn installed_fonts_fall_back_to_bundled_icons() {
        use core_foundation::array::CFArray;
        use core_foundation::base::{CFRange, TCFType};
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::{CFString, CFStringRef};
        use core_text::font::CTFontRef;
        use core_text::font_descriptor::{
            kCTFontCascadeListAttribute, kCTFontFamilyNameAttribute, new_from_attributes,
            CTFontDescriptor,
        };

        #[link(name = "CoreText", kind = "framework")]
        unsafe extern "C" {
            fn CTFontCreateForString(
                font: CTFontRef,
                string: CFStringRef,
                range: CFRange,
            ) -> CTFontRef;
        }

        register_bundled_font_for_fallback();
        let family_key = unsafe { CFString::wrap_under_get_rule(kCTFontFamilyNameAttribute) };
        let cascade_key = unsafe { CFString::wrap_under_get_rule(kCTFontCascadeListAttribute) };
        let bundled = new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
            family_key.clone(),
            CFString::new(BUNDLED_FONT).as_CFType(),
        )]));
        let menlo = new_from_attributes(&CFDictionary::from_CFType_pairs(&[
            (family_key, CFString::new("Menlo").as_CFType()),
            (
                cascade_key,
                CFArray::<CTFontDescriptor>::from_CFTypes(&[bundled]).as_CFType(),
            ),
        ]));
        let menlo = core_text::font::new_from_descriptor(&menlo, 16.);
        assert_eq!(menlo.family_name(), "Menlo");
        let icon = CFString::new("\u{f07c}");
        let drawn_with = unsafe {
            core_text::font::CTFont::wrap_under_create_rule(CTFontCreateForString(
                menlo.as_concrete_TypeRef(),
                icon.as_concrete_TypeRef(),
                CFRange::init(0, icon.char_len()),
            ))
        };
        assert_eq!(drawn_with.family_name(), BUNDLED_FONT);
    }

    #[test]
    fn installed_cjk_fallback_draws_han_while_primary_and_bundled_icons_remain_intact() {
        use core_foundation::array::CFArray;
        use core_foundation::base::{CFRange, TCFType};
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::{CFString, CFStringRef};
        use core_text::font::CTFontRef;
        use core_text::font_descriptor::{
            kCTFontCascadeListAttribute, kCTFontFamilyNameAttribute, new_from_attributes,
            CTFontDescriptor,
        };

        #[link(name = "CoreText", kind = "framework")]
        unsafe extern "C" {
            fn CTFontCreateForString(
                font: CTFontRef,
                string: CFStringRef,
                range: CFRange,
            ) -> CTFontRef;
        }

        register_bundled_font_for_fallback();
        let cjk_family = "Songti SC";
        let probe = core_text::font::new_from_name(cjk_family, 16.);
        if probe.map(|font| font.family_name()).as_deref() != Ok(cjk_family) {
            return;
        }

        let family_key = unsafe { CFString::wrap_under_get_rule(kCTFontFamilyNameAttribute) };
        let cascade_key = unsafe { CFString::wrap_under_get_rule(kCTFontCascadeListAttribute) };
        let cjk_desc = new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
            family_key.clone(),
            CFString::new(cjk_family).as_CFType(),
        )]));
        let bundled_desc = new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
            family_key.clone(),
            CFString::new(BUNDLED_FONT).as_CFType(),
        )]));
        let menlo = new_from_attributes(&CFDictionary::from_CFType_pairs(&[
            (family_key, CFString::new("Menlo").as_CFType()),
            (
                cascade_key,
                CFArray::<CTFontDescriptor>::from_CFTypes(&[cjk_desc, bundled_desc]).as_CFType(),
            ),
        ]));
        let menlo = core_text::font::new_from_descriptor(&menlo, 16.);
        assert_eq!(menlo.family_name(), "Menlo");

        let resolve_for = |sample: &str| {
            let text = CFString::new(sample);
            unsafe {
                core_text::font::CTFont::wrap_under_create_rule(CTFontCreateForString(
                    menlo.as_concrete_TypeRef(),
                    text.as_concrete_TypeRef(),
                    CFRange::init(0, text.char_len()),
                ))
            }
            .family_name()
        };

        assert_eq!(resolve_for("A"), "Menlo");
        assert_eq!(resolve_for("中"), cjk_family);
        assert_eq!(resolve_for("\u{f07c}"), BUNDLED_FONT);
    }
}
