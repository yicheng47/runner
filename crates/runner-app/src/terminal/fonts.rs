#[cfg(any(windows, test))]
use std::borrow::Borrow;
#[cfg(any(windows, test))]
use std::collections::HashMap;
use std::sync::OnceLock;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

use gpui::{font, px, App, AppContext, Context, Entity, Global, Task, TextSystem};
#[cfg(any(windows, test))]
use gpui::{FontId, GlyphId, LineLayout};
#[cfg(windows)]
use gpui::{Pixels, SharedString, TextRun, WindowTextSystem};

pub(crate) const BUNDLED_FONT: &str = "JetBrainsMono Nerd Font Mono";
pub(crate) const BUNDLED_UI_FONT: &str = "Inter";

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

fn bundled_face() -> &'static ttf_parser::Face<'static> {
    static BUNDLED_FACE: OnceLock<ttf_parser::Face<'static>> = OnceLock::new();
    BUNDLED_FACE.get_or_init(|| {
        ttf_parser::Face::parse(crate::assets::JETBRAINS_MONO_FONTS[0], 0)
            .expect("bundled JetBrains Mono font must be valid")
    })
}

fn is_ignored_cmap_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' | '\u{200d}'
    )
}

/// Nerd Font and Powerline icon ranges mapped by the bundled face: BMP PUA,
/// Supplementary PUA-A (Material Design Icons), and IEC Power Symbols. Ordinary
/// Unicode text, punctuation, math, arrows, and symbols stay outside this set
/// so custom primary and fallback fonts remain authoritative.
pub(crate) fn is_terminal_icon_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x23FB..=0x23FE | 0x2B58
    )
}

/// Returns `true` when a terminal cell represents a Nerd Font or Powerline icon
/// covered by `BUNDLED_FONT` (excluding emoji presentation `U+FE0F`).
pub(crate) fn bundled_icon_covers_cell(c: char, zerowidth: Option<&[char]>) -> bool {
    if !is_terminal_icon_char(c) {
        return false;
    }
    if zerowidth.is_some_and(|zw| zw.contains(&'\u{fe0f}')) {
        return false;
    }
    let face = bundled_face();
    if !face.glyph_index(c).is_some_and(|id| id.0 != 0) {
        return false;
    }
    zerowidth.into_iter().flatten().all(|&ch| {
        is_ignored_cmap_char(ch)
            || (is_terminal_icon_char(ch) && face.glyph_index(ch).is_some_and(|id| id.0 != 0))
    })
}

/// Returns `true` when `grapheme` is a Nerd Font or Powerline icon eligible for
/// automatic `BUNDLED_FONT` fallback and every non-selector, non-ZWJ codepoint
/// is an icon codepoint mapped in `BUNDLED_FONT`'s cmap.
#[cfg(any(windows, test))]
pub(crate) fn bundled_icon_covers(grapheme: &str) -> bool {
    if grapheme.contains('\u{fe0f}') {
        return false;
    }
    let mut chars = grapheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !is_terminal_icon_char(first) {
        return false;
    }
    let face = bundled_face();
    if !face.glyph_index(first).is_some_and(|id| id.0 != 0) {
        return false;
    }
    chars.all(|ch| {
        is_ignored_cmap_char(ch)
            || (is_terminal_icon_char(ch) && face.glyph_index(ch).is_some_and(|id| id.0 != 0))
    })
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
/// dropped from fallback chains (#1154). For missing Nerd Font and Powerline
/// icons only, probe `"M" + grapheme` and fall back to `BUNDLED_FONT` when the
/// primary face does not cover the icon and `BUNDLED_FONT` does.
#[cfg(windows)]
pub(crate) fn terminal_cell_fallback_choice(
    text_system: &WindowTextSystem,
    requested_font: &gpui::Font,
    font_size: Pixels,
    grapheme: &str,
) -> FallbackChoice {
    if requested_font.family.as_ref() == BUNDLED_FONT
        || grapheme.is_ascii()
        || !bundled_icon_covers(grapheme)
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
        bundled_icon_covers, bundled_icon_covers_cell, bundled_variant_of, decide_fallback,
        FallbackChoice, FallbackDecisionCache, BUNDLED_FONT, FALLBACK_CACHE_CAPACITY,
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
    fn bundled_icon_covers_nerd_font_and_powerline_icons_only() {
        for icon in [
            "\u{e0b0}",
            "\u{f07c}",
            "\u{f418}",
            "\u{f0001}",
            "\u{23fb}",
            "\u{2b58}",
            "\u{f07c}\u{fe0e}",
        ] {
            assert!(bundled_icon_covers(icon), "{icon:?}");
        }
        assert!(bundled_icon_covers_cell('\u{e0b0}', None));
        assert!(bundled_icon_covers_cell('\u{f07c}', None));
        assert!(bundled_icon_covers_cell('\u{f418}', None));
        assert!(bundled_icon_covers_cell('\u{f0001}', None));
        assert!(bundled_icon_covers_cell('\u{23fb}', None));
        assert!(bundled_icon_covers_cell('\u{2b58}', None));
        assert!(bundled_icon_covers_cell('\u{f07c}', Some(&['\u{fe0e}'])));
    }

    #[test]
    fn bundled_icon_rejects_ordinary_text_narrow_symbols_emoji_and_unmapped_pua() {
        // Narrow non-icon characters covered by JetBrains Mono must never be
        // classified as terminal icons (prevents accidental bundled fallback).
        for ordinary in [
            "a",
            "M",
            "é",
            "e\u{0301}",
            "λ",
            "Ж",
            "→",
            "✓",
            "✗",
            "❯",
            "⚠\u{fe0e}",
            "⏺",
            "中",
            "漢",
            "あ",
            "한",
            "，",
            "。",
            "！",
            "《",
            "》",
            "【",
            "】",
            "⚠\u{fe0f}",
            "\u{f07c}\u{fe0f}",
            "🚀",
            "",
            "\u{fe0e}",
            "\u{fe0f}",
            "\u{200d}",
            "\u{e0100}",
            "\u{f8ff}",
            "\u{f8fe}",
            "e\u{f8ff}",
            "e\u{f07c}",
            "\u{f07c}\u{0301}",
        ] {
            assert!(!bundled_icon_covers(ordinary), "{ordinary:?}");
        }
        assert!(!bundled_icon_covers_cell('✓', None));
        assert!(!bundled_icon_covers_cell('❯', None));
        assert!(!bundled_icon_covers_cell('λ', None));
        assert!(!bundled_icon_covers_cell('→', None));
        assert!(!bundled_icon_covers_cell('é', None));
        assert!(!bundled_icon_covers_cell('e', Some(&['\u{0301}'])));
        assert!(!bundled_icon_covers_cell('⚠', Some(&['\u{fe0e}'])));
        assert!(!bundled_icon_covers_cell('\u{f07c}', Some(&['\u{fe0f}'])));
        assert!(!bundled_icon_covers_cell('\u{f07c}', Some(&['\u{0301}'])));
        assert!(!bundled_icon_covers_cell('\u{f8ff}', None));
        assert!(!bundled_icon_covers_cell('中', None));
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

    fn terminal_font(
        family: &str,
        user_fallbacks: &[&str],
        include_bundled: bool,
        with_symbol_fallback: bool,
    ) -> gpui::Font {
        let mut families: Vec<String> = Vec::new();
        if include_bundled {
            families.push(BUNDLED_FONT.to_owned());
        }
        for user_fallback in user_fallbacks {
            families.push((*user_fallback).to_owned());
        }
        families.extend(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .filter(|platform| !user_fallbacks.contains(platform))
                .map(|family| (*family).to_owned()),
        );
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

            let consolas = terminal_font("Consolas", &[], true, false);
            let consolas_symbol = terminal_font("Consolas", &[], true, true);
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

            // ASCII, CJK, kana, emoji, monochrome symbols, unmapped PUA, and
            // narrow non-icon characters covered by the bundled font (such as
            // ✓, ❯, ⚠\u{fe0e}, e\u{0301}, λ, →, é) must stay Primary so
            // DirectWrite uses the primary + user/platform fallback chain.
            for kept in [
                "A",
                "M",
                "✓",
                "✗",
                "❯",
                "⚠\u{fe0e}",
                "e\u{0301}",
                "é",
                "λ",
                "Ж",
                "→",
                "中",
                "漢",
                "あ",
                "⚠\u{fe0f}",
                "🚀",
                "\u{23fa}",
                "\u{f8ff}",
            ] {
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
            let bundled = terminal_font(BUNDLED_FONT, &[], false, true);
            assert_eq!(
                terminal_cell_fallback_choice(
                    &window_text_system,
                    &bundled,
                    font_size,
                    "\u{f07c}",
                ),
                FallbackChoice::Primary
            );

            // Ordered user fallback families (e.g. [SimSun, Microsoft YaHei])
            // keep bundled icon fallback intact while ordinary text — including
            // narrow non-icon glyphs missing from Consolas — stays on Primary
            // so DirectWrite resolves the ordered user/platform fallback chain
            // instead of BUNDLED_FONT.
            let consolas_text_fallback =
                terminal_font("Consolas", &["SimSun", "Microsoft YaHei"], false, true);
            let consolas_icon_fallback =
                terminal_font("Consolas", &["SimSun", "Microsoft YaHei"], true, true);
            for icon in ["\u{e0b0}", "\u{f07c}", "\u{f418}"] {
                assert_eq!(
                    terminal_cell_fallback_choice(
                        &window_text_system,
                        &consolas_icon_fallback,
                        font_size,
                        icon,
                    ),
                    FallbackChoice::Bundled,
                    "expected {icon:?} with user fallbacks to still fall back to bundled font"
                );
            }
            for kept in ["中", "漢", "あ", "，", "。", "✓", "❯", "⚠\u{fe0e}", "λ", "→"] {
                assert_eq!(
                    terminal_cell_fallback_choice(
                        &window_text_system,
                        &consolas_text_fallback,
                        font_size,
                        kept,
                    ),
                    FallbackChoice::Primary,
                    "expected {kept:?} with user fallbacks to stay Primary"
                );
            }

            // Variable font check when Cascadia Code is installed on this Windows host.
            if text_system
                .all_font_names()
                .iter()
                .any(|name| name == "Cascadia Code")
            {
                let cascadia = terminal_font("Cascadia Code", &[], true, true);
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
                // variable-font named instance; those and narrow symbols stay Primary.
                for native in ["\u{2192}", "\u{03bb}", "\u{00e9}", "✓", "❯", "⚠\u{fe0e}"] {
                    assert_eq!(
                        terminal_cell_fallback_choice(
                            &window_text_system,
                            &cascadia,
                            font_size,
                            native,
                        ),
                        FallbackChoice::Primary,
                        "expected non-icon glyph {native:?} under Cascadia Code to stay Primary"
                    );
                }
            }

            // Selecting Segoe UI Emoji anywhere in an ordered fallback list with
            // the bundled primary must still keep 1-cell U+23FA (⏺) monochrome
            // via Segoe UI Symbol (#1064), while preserving color emoji for ⏺ + U+FE0F.
            for fallbacks in [
                &["Segoe UI Emoji", "SimSun"][..],
                &["SimSun", "Segoe UI Emoji"][..],
            ] {
                let bundled_with_emoji = terminal_font(BUNDLED_FONT, fallbacks, false, false);
                let bundled_symbol =
                    crate::terminal::element::text_presentation_font(&bundled_with_emoji);
                let monochrome = probe_layout(
                    &window_text_system,
                    &bundled_symbol,
                    font_size,
                    "M\u{23fa}".into(),
                );
                assert!(
                    monochrome
                        .runs
                        .iter()
                        .flat_map(|run| &run.glyphs)
                        .any(|glyph| glyph.index == 1 && glyph.id != GlyphId(0) && !glyph.is_emoji),
                    "expected 1-cell U+23FA to remain monochrome even with {fallbacks:?}"
                );
                let color_emoji = probe_layout(
                    &window_text_system,
                    &bundled_with_emoji,
                    font_size,
                    "M\u{23fa}\u{fe0f}".into(),
                );
                assert!(
                    color_emoji
                        .runs
                        .iter()
                        .flat_map(|run| &run.glyphs)
                        .any(|glyph| glyph.index == 1 && glyph.id != GlyphId(0) && glyph.is_emoji),
                    "expected U+23FA + U+FE0F to retain color emoji with {fallbacks:?}"
                );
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
    fn installed_terminal_fallback_serves_missing_scripts_while_icon_chain_uses_bundled() {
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
        let fallback_family = "Songti SC";
        let probe = core_text::font::new_from_name(fallback_family, 16.);
        if probe.map(|font| font.family_name()).as_deref() != Ok(fallback_family) {
            return;
        }

        let family_key = unsafe { CFString::wrap_under_get_rule(kCTFontFamilyNameAttribute) };
        let cascade_key = unsafe { CFString::wrap_under_get_rule(kCTFontCascadeListAttribute) };
        let fallback_desc = new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
            family_key.clone(),
            CFString::new(fallback_family).as_CFType(),
        )]));
        let bundled_desc = new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
            family_key.clone(),
            CFString::new(BUNDLED_FONT).as_CFType(),
        )]));

        let text_menlo = core_text::font::new_from_descriptor(
            &new_from_attributes(&CFDictionary::from_CFType_pairs(&[
                (family_key.clone(), CFString::new("Menlo").as_CFType()),
                (
                    cascade_key.clone(),
                    CFArray::<CTFontDescriptor>::from_CFTypes(std::slice::from_ref(&fallback_desc))
                        .as_CFType(),
                ),
            ])),
            16.,
        );
        let icon_menlo = core_text::font::new_from_descriptor(
            &new_from_attributes(&CFDictionary::from_CFType_pairs(&[
                (family_key, CFString::new("Menlo").as_CFType()),
                (
                    cascade_key,
                    CFArray::<CTFontDescriptor>::from_CFTypes(&[bundled_desc, fallback_desc])
                        .as_CFType(),
                ),
            ])),
            16.,
        );
        assert_eq!(text_menlo.family_name(), "Menlo");
        assert_eq!(icon_menlo.family_name(), "Menlo");

        let resolve_for = |font: &core_text::font::CTFont, sample: &str| {
            let text = CFString::new(sample);
            unsafe {
                core_text::font::CTFont::wrap_under_create_rule(CTFontCreateForString(
                    font.as_concrete_TypeRef(),
                    text.as_concrete_TypeRef(),
                    CFRange::init(0, text.char_len()),
                ))
            }
            .family_name()
        };

        // Primary covers ASCII and Greek/Cyrillic/arrows; fallback serves Han and kana;
        // a script missing from both (Hangul) recovers through CoreText's platform fallback.
        assert_eq!(resolve_for(&text_menlo, "A"), "Menlo");
        assert_eq!(resolve_for(&text_menlo, "λ"), "Menlo");
        assert_eq!(resolve_for(&text_menlo, "中"), fallback_family);
        assert_eq!(resolve_for(&text_menlo, "あ"), fallback_family);
        let hangul_family = resolve_for(&text_menlo, "한");
        assert_ne!(hangul_family, "Menlo");
        assert_ne!(hangul_family, fallback_family);
        assert_ne!(hangul_family, BUNDLED_FONT);
        // Ordinary text chain never pulls in bundled JetBrains Mono automatically.
        assert_ne!(resolve_for(&text_menlo, "⚠\u{fe0e}"), BUNDLED_FONT);

        // Icon chain keeps bundled JetBrains Mono ahead of the user fallback for missing icons.
        assert_eq!(resolve_for(&icon_menlo, "\u{f07c}"), BUNDLED_FONT);

        // Ordered multi-entry fallbacks: swapping two installed families covering
        // '中' switches the resolved family, and a glyph missing from entry 1
        // falls through to entry 2 (e.g. Hangul '한' via Apple SD Gothic Neo).
        let family_key = unsafe { CFString::wrap_under_get_rule(kCTFontFamilyNameAttribute) };
        let cascade_key = unsafe { CFString::wrap_under_get_rule(kCTFontCascadeListAttribute) };
        let build_menlo = |explicit: &[&str]| {
            let descs: Vec<CTFontDescriptor> = explicit
                .iter()
                .map(|name| {
                    new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
                        family_key.clone(),
                        CFString::new(name).as_CFType(),
                    )]))
                })
                .collect();
            core_text::font::new_from_descriptor(
                &new_from_attributes(&CFDictionary::from_CFType_pairs(&[
                    (family_key.clone(), CFString::new("Menlo").as_CFType()),
                    (
                        cascade_key.clone(),
                        CFArray::<CTFontDescriptor>::from_CFTypes(&descs).as_CFType(),
                    ),
                ])),
                16.,
            )
        };
        let second_cjk = "Kaiti SC";
        if core_text::font::new_from_name(second_cjk, 16.)
            .map(|font| font.family_name())
            .as_deref()
            == Ok(second_cjk)
        {
            let songti_first = build_menlo(&[fallback_family, second_cjk]);
            let kaiti_first = build_menlo(&[second_cjk, fallback_family]);
            assert_eq!(resolve_for(&songti_first, "中"), fallback_family);
            assert_eq!(resolve_for(&kaiti_first, "中"), second_cjk);
        }
        let hangul_font = "Apple SD Gothic Neo";
        if core_text::font::new_from_name(hangul_font, 16.)
            .map(|font| font.family_name())
            .as_deref()
            == Ok(hangul_font)
        {
            let ordered = build_menlo(&[fallback_family, hangul_font]);
            assert_eq!(resolve_for(&ordered, "中"), fallback_family);
            assert_eq!(resolve_for(&ordered, "한"), hangul_font);
        }

        // Selecting Apple Color Emoji anywhere in an ordered fallback list must
        // not turn 1-cell U+23FA (⏺) into a color emoji on the monochrome
        // text-presentation path, while ⏺ + U+FE0F keeps color emoji on the base
        // chain. Mirror GPUI's CoreText cascade construction by prepending
        // explicit fallbacks ahead of CoreText's default cascade list.
        let base_ct = core_text::font::new_from_name(BUNDLED_FONT, 16.)
            .expect("registered bundled font must resolve in CoreText");
        let default_cascade = core_text::font::cascade_list_for_languages(
            &base_ct,
            &CFArray::<CFString>::from_CFTypes(&[]),
        );
        let build_cascade_font = |explicit: &[String]| {
            let mut descs: Vec<CTFontDescriptor> = explicit
                .iter()
                .map(|name| {
                    new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
                        family_key.clone(),
                        CFString::new(name).as_CFType(),
                    )]))
                })
                .collect();
            descs.extend(default_cascade.iter().map(|desc| desc.clone()));
            core_text::font::new_from_descriptor(
                &new_from_attributes(&CFDictionary::from_CFType_pairs(&[
                    (family_key.clone(), CFString::new(BUNDLED_FONT).as_CFType()),
                    (
                        cascade_key.clone(),
                        CFArray::<CTFontDescriptor>::from_CFTypes(&descs).as_CFType(),
                    ),
                ])),
                16.,
            )
        };
        for fallbacks in [
            vec!["Apple Color Emoji", "Microsoft YaHei", "sans-serif"],
            vec![
                fallback_family,
                "Apple Color Emoji",
                "Microsoft YaHei",
                "sans-serif",
            ],
        ] {
            let mut bundled_with_emoji = gpui::font(BUNDLED_FONT);
            bundled_with_emoji.fallbacks = Some(gpui::FontFallbacks::from_fonts(
                fallbacks.iter().map(|s| (*s).to_owned()).collect(),
            ));
            let monochrome_font =
                crate::terminal::element::text_presentation_font(&bundled_with_emoji);
            let mono_ct =
                build_cascade_font(monochrome_font.fallbacks.as_ref().unwrap().fallback_list());
            let color_ct = build_cascade_font(
                bundled_with_emoji
                    .fallbacks
                    .as_ref()
                    .unwrap()
                    .fallback_list(),
            );
            assert_eq!(resolve_for(&color_ct, "\u{23fa}"), "Apple Color Emoji");
            assert_ne!(resolve_for(&mono_ct, "\u{23fa}"), "Apple Color Emoji");
            assert_eq!(
                resolve_for(&color_ct, "\u{23fa}\u{fe0f}"),
                "Apple Color Emoji"
            );
        }
    }
}
