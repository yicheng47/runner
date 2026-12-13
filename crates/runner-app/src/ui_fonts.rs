// Interface-font selection is macOS-only. Other platforms keep the legacy
// Inter interface font, so the catalog machinery is intentionally unused.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(all(target_os = "macos", not(test)))]
use std::collections::BTreeMap;

use gpui::{font, Font, FontFallbacks};
#[cfg(target_os = "macos")]
use gpui::{FontFeatures, FontStyle, FontWeight};

use crate::app_settings::AppSettings;
use crate::ui::SelectOption;

#[cfg(target_os = "macos")]
pub(crate) const DEFAULT_CHINESE_FAMILY: &str = "PingFang SC";
#[cfg(windows)]
pub(crate) const DEFAULT_CHINESE_FAMILY: &str = "Microsoft YaHei";
#[cfg(target_os = "linux")]
pub(crate) const DEFAULT_CHINESE_FAMILY: &str = "Noto Sans CJK SC";
/// GPUI's platform UI font. On macOS this is SF Pro Text, which Core Text
/// does not expose through its font collection, so it needs a synthetic
/// picker entry rather than a catalog lookup.
pub(crate) const SYSTEM_UI_FAMILY: &str = ".SystemUIFont";
#[cfg(target_os = "macos")]
pub(crate) const DEFAULT_ENGLISH_FAMILY: &str = SYSTEM_UI_FAMILY;
#[cfg(windows)]
pub(crate) const DEFAULT_ENGLISH_FAMILY: &str = "Segoe UI";
#[cfg(target_os = "linux")]
pub(crate) const DEFAULT_ENGLISH_FAMILY: &str = "Noto Sans";
pub(crate) const DEFAULT_SIZE: f32 = 13.0;
pub(crate) const MIN_SIZE: f32 = 9.0;
pub(crate) const MAX_SIZE: f32 = 24.0;
pub(crate) const SIZE_STEP: f32 = 0.5;

/// A marker used in the fallback list. `gpui_platform_apple` resolves the
/// remainder with `kCTFontNameAttribute`, so the fallback draws the chosen
/// face instead of inheriting the primary font's weight and slant.
const POSTSCRIPT_PREFIX: &str = "ps:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum UiFaceStyle {
    Normal,
    Italic,
    Oblique,
}

#[cfg(target_os = "macos")]
impl From<font_kit::properties::Style> for UiFaceStyle {
    fn from(style: font_kit::properties::Style) -> Self {
        match style {
            font_kit::properties::Style::Normal => Self::Normal,
            font_kit::properties::Style::Italic => Self::Italic,
            font_kit::properties::Style::Oblique => Self::Oblique,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiFontFace {
    pub(crate) postscript_name: String,
    pub(crate) label: String,
    pub(crate) weight: u32,
    pub(crate) style: UiFaceStyle,
    pub(crate) chinese: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiFontFamily {
    pub(crate) name: String,
    pub(crate) faces: Vec<UiFontFace>,
    pub(crate) chinese: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UiFontCatalog {
    pub(crate) families: Vec<UiFontFamily>,
}

impl UiFontCatalog {
    pub(crate) fn family(&self, name: &str) -> Option<&UiFontFamily> {
        self.families.iter().find(|family| family.name == name)
    }

    pub(crate) fn face_by_postscript(
        &self,
        postscript: &str,
    ) -> Option<(&UiFontFamily, &UiFontFace)> {
        self.families.iter().find_map(|family| {
            family
                .faces
                .iter()
                .find(|face| face.postscript_name == postscript)
                .map(|face| (family, face))
        })
    }

    fn is_loaded(&self) -> bool {
        !self.families.is_empty()
    }
}

impl UiFontFamily {
    fn face(&self, postscript: &str) -> Option<&UiFontFace> {
        self.faces
            .iter()
            .find(|face| face.postscript_name == postscript)
    }

    fn nearest_face(&self, weight: u32, style: UiFaceStyle) -> Option<&UiFontFace> {
        let mut candidates: Vec<&UiFontFace> = self
            .faces
            .iter()
            .filter(|face| face.style == style)
            .collect();
        candidates
            .drain(..)
            .min_by_key(|face| (face.weight.abs_diff(weight), face.label.to_lowercase()))
            .or_else(|| self.regular_face())
    }

    fn regular_face(&self) -> Option<&UiFontFace> {
        self.faces
            .iter()
            .filter(|face| face.style == UiFaceStyle::Normal)
            .min_by_key(|face| (face.weight.abs_diff(400), face.label.to_lowercase()))
            .or_else(|| self.faces.first())
    }

    #[cfg(target_os = "macos")]
    fn nearest_chinese_face(&self, weight: u32, style: UiFaceStyle) -> Option<&UiFontFace> {
        let mut candidates: Vec<&UiFontFace> =
            self.faces.iter().filter(|face| face.chinese).collect();
        candidates
            .drain(..)
            .min_by_key(|face| {
                (
                    face.weight.abs_diff(weight),
                    face.style != style,
                    face.label.to_lowercase(),
                )
            })
            .or_else(|| self.faces.iter().find(|face| face.chinese))
    }
}

#[cfg(all(target_os = "macos", not(test)))]
fn lenient_font_traits(font: &font_kit::font::Font) -> bool {
    use core_foundation::number::CFNumber;
    use core_text::font_descriptor::{
        kCTFontSlantTrait, kCTFontSymbolicTrait, kCTFontWeightTrait, kCTFontWidthTrait,
    };

    let traits = font.native_font().all_traits();
    let has_number = |key| {
        traits
            .find(key)
            .and_then(|value| value.downcast::<CFNumber>())
            .is_some()
    };
    unsafe {
        has_number(kCTFontSymbolicTrait)
            && has_number(kCTFontWidthTrait)
            && has_number(kCTFontWeightTrait)
            && has_number(kCTFontSlantTrait)
    }
}

#[cfg(all(target_os = "macos", not(test)))]
pub(crate) fn load_catalog() -> UiFontCatalog {
    use font_kit::source::SystemSource;

    let mut families: BTreeMap<String, Vec<UiFontFace>> = BTreeMap::new();
    for handle in SystemSource::new().all_fonts().unwrap_or_default() {
        let Ok(font) = handle.load() else {
            continue;
        };
        if !lenient_font_traits(&font) {
            eprintln!("skipping a font with unreadable Core Text traits");
            continue;
        }
        let family = font.family_name();
        if family.is_empty() || family.starts_with('.') {
            continue;
        }
        let properties = font.properties();
        let postscript_name = font
            .postscript_name()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| font.full_name());
        if postscript_name.is_empty() {
            continue;
        }
        let full_name = font.full_name();
        let label = full_name
            .strip_prefix(&format!("{family} "))
            .filter(|label| !label.is_empty())
            .unwrap_or_default()
            .to_owned();
        let chinese = font.glyph_for_char('中').is_some() && font.glyph_for_char('文').is_some();
        let faces = families.entry(family).or_default();
        if faces
            .iter()
            .any(|face| face.postscript_name == postscript_name)
        {
            continue;
        }
        faces.push(UiFontFace {
            postscript_name,
            label,
            weight: (properties.weight.0.round() as u32).clamp(1, 1000),
            style: properties.style.into(),
            chinese,
        });
    }

    let mut families = families
        .into_iter()
        .map(|(name, mut faces)| {
            faces.sort_by_key(|face| {
                (
                    face.weight,
                    match face.style {
                        UiFaceStyle::Normal => 0,
                        UiFaceStyle::Italic => 1,
                        UiFaceStyle::Oblique => 2,
                    },
                    face.label.to_lowercase(),
                )
            });
            let chinese = faces.iter().any(|face| face.chinese);
            UiFontFamily {
                name,
                faces,
                chinese,
            }
        })
        .collect::<Vec<_>>();
    families.sort_by_key(|family| family.name.to_lowercase());
    UiFontCatalog { families }
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn load_catalog() -> UiFontCatalog {
    UiFontCatalog::default()
}

pub(crate) fn normalize_size(size: f32) -> f32 {
    if !size.is_finite() {
        return DEFAULT_SIZE;
    }
    ((size.clamp(MIN_SIZE, MAX_SIZE) / SIZE_STEP).round() * SIZE_STEP).clamp(MIN_SIZE, MAX_SIZE)
}

#[cfg(target_os = "macos")]
pub(crate) fn scale_for_size(size: f32) -> f32 {
    normalize_size(size) / DEFAULT_SIZE
}

#[cfg(target_os = "macos")]
pub(crate) fn chinese_family(settings: &AppSettings) -> &str {
    settings
        .ui_font_chinese_family
        .as_deref()
        .unwrap_or(DEFAULT_CHINESE_FAMILY)
}

#[cfg(target_os = "macos")]
pub(crate) fn english_family(settings: &AppSettings) -> &str {
    settings
        .ui_font_english_family
        .as_deref()
        .unwrap_or(DEFAULT_ENGLISH_FAMILY)
}

/// Whether a saved family has disappeared or cannot serve the selected
/// language, so the settings page can say the default is being rendered.
#[cfg(target_os = "macos")]
pub(crate) fn falls_back(
    settings: &AppSettings,
    catalog: Option<&UiFontCatalog>,
    chinese: bool,
) -> bool {
    let Some(catalog) = catalog.filter(|catalog| catalog.is_loaded()) else {
        return false;
    };
    let family = if chinese {
        chinese_family(settings)
    } else {
        english_family(settings)
    };
    if family == SYSTEM_UI_FAMILY {
        return false;
    }
    let Some(info) = catalog.family(family) else {
        return true;
    };
    chinese && !info.chinese
}

/// Whether a saved face has disappeared from its still-installed family.
#[cfg(target_os = "macos")]
pub(crate) fn face_falls_back(
    settings: &AppSettings,
    catalog: Option<&UiFontCatalog>,
    chinese: bool,
) -> bool {
    let Some(catalog) = catalog.filter(|catalog| catalog.is_loaded()) else {
        return false;
    };
    let (family, face) = if chinese {
        (
            chinese_family(settings),
            settings.ui_font_chinese_face.as_deref(),
        )
    } else {
        (
            english_family(settings),
            settings.ui_font_english_face.as_deref(),
        )
    };
    let Some(info) = catalog.family(family) else {
        return false;
    };
    face.is_some_and(|face| info.face(face).is_none())
}

/// The face a family should show, preferring the saved face's weight and
/// slant when a family changes but preserving an exact match when it exists.
pub(crate) fn matching_face_postscript(
    catalog: Option<&UiFontCatalog>,
    family: &str,
    previous_face: Option<&str>,
) -> Option<String> {
    let catalog = catalog.filter(|catalog| catalog.is_loaded())?;
    let info = catalog.family(family)?;
    if let Some(previous) = previous_face
        && let Some(face) = info.face(previous)
    {
        return Some(face.postscript_name.clone());
    }
    let previous = previous_face.and_then(|face| catalog.face_by_postscript(face));
    let (weight, style) = previous.map_or((400, UiFaceStyle::Normal), |(_, face)| {
        (face.weight, face.style)
    });
    info.nearest_face(weight, style)
        .map(|face| face.postscript_name.clone())
}

pub(crate) fn chinese_family_names(catalog: Option<&UiFontCatalog>) -> Vec<String> {
    catalog
        .filter(|catalog| catalog.is_loaded())
        .map(|catalog| {
            catalog
                .families
                .iter()
                .filter(|family| family.chinese)
                .map(|family| family.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn family_names(catalog: Option<&UiFontCatalog>) -> Vec<String> {
    catalog
        .filter(|catalog| catalog.is_loaded())
        .map(|catalog| {
            catalog
                .families
                .iter()
                .map(|family| family.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn family_option(name: &str, unavailable: bool) -> SelectOption {
    family_option_with_label(name, name, unavailable)
}

fn family_option_with_label(
    name: &str,
    label: impl Into<crate::i18n::Text>,
    unavailable: bool,
) -> SelectOption {
    let option = SelectOption::new(name, label);
    if unavailable {
        option.description(crate::i18n::message("appearance.font_unavailable"))
    } else {
        option
    }
}

fn face_option(face: &UiFontFace) -> SelectOption {
    let label = if face.label.is_empty() {
        crate::i18n::message("appearance.regular")
    } else {
        face.label.clone().into()
    };
    SelectOption::new(face.postscript_name.clone(), label)
}

fn family_options(
    requested: Option<&str>,
    default: &str,
    names: Vec<String>,
    catalog: Option<&UiFontCatalog>,
) -> Vec<SelectOption> {
    let selected = requested.unwrap_or(default);
    let mut options = Vec::with_capacity(names.len() + 1);
    let selected_exists = names.iter().any(|name| name == selected);
    if !selected_exists {
        let unavailable = catalog.is_some_and(UiFontCatalog::is_loaded);
        options.push(family_option(selected, unavailable));
    }
    options.extend(names.iter().map(|name| family_option(name, false)));
    options
}

pub(crate) fn chinese_family_options(
    requested: Option<&str>,
    catalog: Option<&UiFontCatalog>,
) -> Vec<SelectOption> {
    let names = chinese_family_names(catalog);
    family_options(requested, DEFAULT_CHINESE_FAMILY, names, catalog)
}

pub(crate) fn english_family_options(
    requested: Option<&str>,
    catalog: Option<&UiFontCatalog>,
) -> Vec<SelectOption> {
    let names = family_names(catalog);
    let selected = requested.unwrap_or(DEFAULT_ENGLISH_FAMILY);
    let mut options = Vec::with_capacity(names.len() + 1);
    if cfg!(target_os = "macos") {
        options.push(family_option_with_label(
            SYSTEM_UI_FAMILY,
            "SF Pro Text",
            false,
        ));
    }
    if selected != SYSTEM_UI_FAMILY && !names.iter().any(|name| name == selected) {
        let unavailable = catalog.is_some_and(UiFontCatalog::is_loaded);
        options.push(family_option(selected, unavailable));
    }
    options.extend(names.iter().map(|name| family_option(name, false)));
    options
}

fn selected_face_options(
    saved: Option<&str>,
    family: &str,
    catalog: Option<&UiFontCatalog>,
) -> Vec<SelectOption> {
    let faces = catalog
        .filter(|catalog| catalog.is_loaded())
        .and_then(|catalog| catalog.family(family))
        .map(|family| family.faces.clone())
        .unwrap_or_default();
    let mut options = Vec::with_capacity(faces.len() + 2);
    if faces.is_empty() {
        options.push(SelectOption::new(
            "",
            crate::i18n::message("appearance.regular"),
        ));
    }
    let saved_exists = faces
        .iter()
        .any(|face| Some(face.postscript_name.as_str()) == saved);
    if let Some(saved) = saved
        && !saved_exists
    {
        let option = SelectOption::new(saved.to_owned(), saved.to_owned());
        let loaded = catalog.is_some_and(UiFontCatalog::is_loaded);
        options.push(if loaded {
            option.description(crate::i18n::message("appearance.font_unavailable"))
        } else {
            option
        });
    }
    options.extend(faces.iter().map(face_option));
    options
}

/// The selector value for a family's face. With no explicit choice, show the
/// face the renderer would use, so the picker never needs a synthetic option.
pub(crate) fn face_selector_value(
    saved: Option<&str>,
    family: &str,
    catalog: Option<&UiFontCatalog>,
) -> String {
    if let Some(saved) = saved {
        return saved.to_owned();
    }
    catalog
        .filter(|catalog| catalog.is_loaded())
        .and_then(|catalog| catalog.family(family))
        .and_then(UiFontFamily::regular_face)
        .map(|face| face.postscript_name.clone())
        .unwrap_or_default()
}

pub(crate) fn chinese_face_options(
    saved: Option<&str>,
    family: &str,
    catalog: Option<&UiFontCatalog>,
) -> Vec<SelectOption> {
    selected_face_options(saved, family, catalog)
}

pub(crate) fn english_face_options(
    saved: Option<&str>,
    family: &str,
    catalog: Option<&UiFontCatalog>,
) -> Vec<SelectOption> {
    selected_face_options(saved, family, catalog)
}

pub(crate) fn app_font(settings: &AppSettings, catalog: Option<&UiFontCatalog>) -> Font {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (settings, catalog);
        let mut primary = font("Inter");
        primary.fallbacks = Some(FontFallbacks::from_fonts(
            runner_app::platform_fonts::APP_FONT_FALLBACKS
                .iter()
                .map(|family| (*family).to_owned())
                .collect(),
        ));
        primary
    }
    #[cfg(target_os = "macos")]
    {
        app_font_macos(settings, catalog)
    }
}

#[cfg(target_os = "macos")]
fn app_font_macos(settings: &AppSettings, catalog: Option<&UiFontCatalog>) -> Font {
    let catalog = catalog.filter(|catalog| catalog.is_loaded());
    let english_family = resolved_family(
        catalog,
        english_family(settings),
        DEFAULT_ENGLISH_FAMILY,
        false,
    );
    let chinese_family = resolved_family(
        catalog,
        chinese_family(settings),
        DEFAULT_CHINESE_FAMILY,
        true,
    );

    let english_face = catalog.and_then(|catalog| {
        let family = catalog.family(english_family)?;
        family
            .faces
            .iter()
            .find(|face| {
                Some(face.postscript_name.as_str()) == settings.ui_font_english_face.as_deref()
            })
            .or_else(|| family.regular_face())
    });

    let chinese_face = catalog.and_then(|catalog| {
        let family = catalog.family(chinese_family)?;
        family
            .faces
            .iter()
            .find(|face| {
                Some(face.postscript_name.as_str()) == settings.ui_font_chinese_face.as_deref()
            })
            .or_else(|| family.regular_face())
    });

    let mut primary = font(
        english_face
            .map(|face| format!("{POSTSCRIPT_PREFIX}{}", face.postscript_name))
            .unwrap_or_else(|| english_family.to_owned()),
    );
    if let Some(face) = english_face {
        primary.weight = FontWeight(face.weight as f32);
        primary.style = match face.style {
            UiFaceStyle::Normal => FontStyle::Normal,
            UiFaceStyle::Italic => FontStyle::Italic,
            UiFaceStyle::Oblique => FontStyle::Oblique,
        };
    }

    // Include the smoothing state in the font key so a toggle does not reuse
    // glyphs rasterized under the previous `shouldSmoothFonts` setting.
    let smoothing_tag = if settings.ui_font_smoothing { 1 } else { 0 };
    primary.features = FontFeatures(std::sync::Arc::new(vec![(
        "zzzz".to_owned(),
        smoothing_tag,
    )]));

    let mut fallbacks = Vec::new();
    if let Some(face) = chinese_face {
        fallbacks.push(format!("{POSTSCRIPT_PREFIX}{}", face.postscript_name));
        if !face.chinese
            && let Some(fallback) = catalog
                .and_then(|catalog| catalog.family(chinese_family))
                .and_then(|family| family.nearest_chinese_face(face.weight, face.style))
            && fallback.postscript_name != face.postscript_name
        {
            fallbacks.push(format!("{POSTSCRIPT_PREFIX}{}", fallback.postscript_name));
        }
    } else if catalog
        .and_then(|catalog| catalog.family(chinese_family))
        .is_some()
    {
        fallbacks.push(chinese_family.to_owned());
    }
    fallbacks.extend(
        runner_app::platform_fonts::APP_FONT_FALLBACKS
            .iter()
            .map(|family| (*family).to_owned()),
    );
    primary.fallbacks = Some(FontFallbacks::from_fonts(fallbacks));
    primary
}

#[cfg(target_os = "macos")]
fn resolved_family<'a>(
    catalog: Option<&'a UiFontCatalog>,
    requested: &'a str,
    default: &'a str,
    chinese: bool,
) -> &'a str {
    let Some(catalog) = catalog else {
        return requested;
    };
    if catalog
        .family(requested)
        .is_some_and(|family| !chinese || family.chinese)
    {
        return requested;
    }
    if catalog
        .family(default)
        .is_some_and(|family| !chinese || family.chinese)
    {
        return default;
    }
    ".SystemUIFont"
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use gpui::px;

    fn face(postscript: &str, label: &str, weight: u32, style: UiFaceStyle) -> UiFontFace {
        UiFontFace {
            postscript_name: postscript.into(),
            label: label.into(),
            weight,
            style,
            chinese: true,
        }
    }

    fn catalog() -> UiFontCatalog {
        UiFontCatalog {
            families: vec![
                UiFontFamily {
                    name: "PingFang SC".into(),
                    faces: vec![
                        face("PingFangSC-Regular", "Regular", 400, UiFaceStyle::Normal),
                        face("PingFangSC-Semibold", "Semibold", 600, UiFaceStyle::Normal),
                    ],
                    chinese: true,
                },
                UiFontFamily {
                    name: "SF Pro Text".into(),
                    faces: vec![
                        face("SFProText-Regular", "Regular", 400, UiFaceStyle::Normal),
                        face("SFProText-Semibold", "Semibold", 600, UiFaceStyle::Normal),
                    ],
                    chinese: false,
                },
            ],
        }
    }

    #[test]
    fn shaping_keeps_the_smoothing_policy_on_fallback_runs() {
        use gpui::PlatformTextSystem;
        use gpui_platform_apple::AppleTextSystem;

        let fonts = AppleTextSystem::new();
        let text = "A中";
        let layout = |font: &gpui::Font| {
            let font_id = fonts.font_id(font).unwrap();
            let line = fonts.layout_line(
                text,
                px(16.),
                &[gpui::FontRun {
                    len: text.len(),
                    font_id,
                }],
            );
            (font_id, line)
        };
        let fallback_id = |layout: &gpui::LineLayout, source: gpui::FontId| {
            layout
                .runs
                .iter()
                .map(|run| run.font_id)
                .find(|font_id| *font_id != source)
                .expect("expected a fallback run for 中")
        };

        let mut ui_off = font("Helvetica");
        ui_off.features = super::FontFeatures(std::sync::Arc::new(vec![("zzzz".into(), 0)]));
        let (off_id, off_layout) = layout(&ui_off);
        assert!(off_layout.runs.len() > 1);
        let off_fallback = fallback_id(&off_layout, off_id);

        let terminal = font("Helvetica");
        let (terminal_id, terminal_layout) = layout(&terminal);
        assert_ne!(fallback_id(&terminal_layout, terminal_id), off_fallback);

        let mut ui_on = font("Helvetica");
        ui_on.features = super::FontFeatures(std::sync::Arc::new(vec![("zzzz".into(), 1)]));
        let (on_id, on_layout) = layout(&ui_on);
        let on_fallback = fallback_id(&on_layout, on_id);
        assert_ne!(on_fallback, off_fallback);

        let (repeat_id, repeat_off) = layout(&ui_off);
        assert_eq!(fallback_id(&repeat_off, repeat_id), off_fallback);

        // A multi-source line: the first run ends in a non-BMP emoji, so
        // UTF-8 and UTF-16 offsets differ before the Chinese fallback run.
        let mixed_text = "😀中";
        let mixed = fonts.layout_line(
            mixed_text,
            px(16.),
            &[
                gpui::FontRun {
                    len: "😀".len(),
                    font_id: off_id,
                },
                gpui::FontRun {
                    len: "中".len(),
                    font_id: on_id,
                },
            ],
        );
        assert!(
            mixed.runs.iter().any(|run| run.font_id == on_fallback),
            "the Chinese fallback did not inherit the second source run's policy"
        );

        // CoreText drops a leading BOM, so the first run inserts no UTF-16
        // units. The Chinese run's index starts at 0 and must map to the
        // second source run, not the BOM's run.
        let bom_text = "\u{feff}中";
        let bom = fonts.layout_line(
            bom_text,
            px(16.),
            &[
                gpui::FontRun {
                    len: "\u{feff}".len(),
                    font_id: off_id,
                },
                gpui::FontRun {
                    len: "中".len(),
                    font_id: on_id,
                },
            ],
        );
        assert!(
            bom.runs.iter().any(|run| run.font_id == on_fallback),
            "the Chinese fallback did not ignore the dropped BOM run"
        );
    }

    #[test]
    fn primary_and_chinese_faces_resolve_independently() {
        let settings = AppSettings {
            ui_font_english_family: Some("SF Pro Text".into()),
            ui_font_english_face: Some("SFProText-Semibold".into()),
            ui_font_chinese_family: Some("PingFang SC".into()),
            ui_font_chinese_face: Some("PingFangSC-Regular".into()),
            ..AppSettings::default()
        };

        let font = app_font(&settings, Some(&catalog()));
        assert_eq!(font.family.as_ref(), "ps:SFProText-Semibold");
        assert_eq!(font.weight, FontWeight(600.));
        assert_eq!(
            font.fallbacks.as_ref().unwrap().fallback_list()[0],
            "ps:PingFangSC-Regular"
        );
    }

    #[test]
    fn a_latin_only_face_falls_back_to_a_chinese_covering_face() {
        let mut catalog = catalog();
        catalog.families[0].faces.push(UiFontFace {
            postscript_name: "PingFangSC-LatinItalic".into(),
            label: "Latin Italic".into(),
            weight: 400,
            style: UiFaceStyle::Italic,
            chinese: false,
        });
        let settings = AppSettings {
            ui_font_chinese_family: Some("PingFang SC".into()),
            ui_font_chinese_face: Some("PingFangSC-LatinItalic".into()),
            ..AppSettings::default()
        };

        let font = app_font(&settings, Some(&catalog));
        let fallbacks = font.fallbacks.as_ref().unwrap().fallback_list();
        assert_eq!(fallbacks[0], "ps:PingFangSC-LatinItalic");
        assert_eq!(fallbacks[1], "ps:PingFangSC-Regular");
    }

    #[test]
    fn unavailable_families_fall_back_without_empty_fallbacks() {
        let settings = AppSettings {
            ui_font_english_family: Some("Missing English".into()),
            ui_font_chinese_family: Some("Missing Chinese".into()),
            ..AppSettings::default()
        };

        let font = app_font(&settings, Some(&catalog()));
        assert_eq!(font.family.as_ref(), DEFAULT_ENGLISH_FAMILY);
        assert_eq!(
            font.fallbacks.as_ref().unwrap().fallback_list()[0],
            "ps:PingFangSC-Regular"
        );
    }

    #[test]
    fn chinese_family_list_excludes_latin_only_families() {
        assert_eq!(
            chinese_family_names(Some(&catalog())),
            vec!["PingFang SC".to_owned()]
        );
    }

    #[test]
    fn changing_family_keeps_the_nearest_style() {
        let previous =
            matching_face_postscript(Some(&catalog()), "PingFang SC", Some("SFProText-Semibold"));
        assert_eq!(previous.as_deref(), Some("PingFangSC-Semibold"));
    }

    #[test]
    fn unavailable_warnings_distinguish_families_and_faces() {
        let catalog = catalog();
        let mut settings = AppSettings::default();
        assert!(!falls_back(&settings, Some(&catalog), true));
        assert!(!face_falls_back(&settings, Some(&catalog), true));
        assert!(!falls_back(&settings, Some(&catalog), false));
        assert!(!face_falls_back(&settings, Some(&catalog), false));

        settings.ui_font_chinese_family = Some("Missing".into());
        assert!(falls_back(&settings, Some(&catalog), true));
        assert!(!face_falls_back(&settings, Some(&catalog), true));

        settings.ui_font_chinese_family = Some("PingFang SC".into());
        settings.ui_font_chinese_face = Some("MissingFace".into());
        assert!(!falls_back(&settings, Some(&catalog), true));
        assert!(face_falls_back(&settings, Some(&catalog), true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn english_family_options_offer_the_system_ui_font() {
        let options = english_family_options(None, Some(&catalog()));
        assert_eq!(options[0].value, SYSTEM_UI_FAMILY);
        assert_eq!(options[0].label, "SF Pro Text");
        assert!(options.iter().any(|option| option.value == "PingFang SC"));
        assert!(options.iter().all(|option| option.leading.is_none()));

        let faces = english_face_options(None, "PingFang SC", Some(&catalog()));
        assert!(!faces.is_empty());
        assert!(faces.iter().all(|option| option.leading.is_none()));
    }

    #[test]
    fn face_options_only_include_installed_faces() {
        let catalog = catalog();
        let options = chinese_face_options(None, "PingFang SC", Some(&catalog));
        assert_eq!(
            options
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            vec!["PingFangSC-Regular", "PingFangSC-Semibold"]
        );
        assert_eq!(
            face_selector_value(None, "PingFang SC", Some(&catalog)),
            "PingFangSC-Regular"
        );
        assert_eq!(
            face_selector_value(Some("PingFangSC-Semibold"), "PingFang SC", Some(&catalog)),
            "PingFangSC-Semibold"
        );

        let loading = chinese_face_options(None, "PingFang SC", None);
        assert_eq!(loading.len(), 1);
        assert_eq!(loading[0].value, "");
        assert_eq!(face_selector_value(None, "PingFang SC", None), "");
    }

    #[test]
    fn a_face_without_a_style_name_is_labelled_regular() {
        let option = face_option(&face("AndaleMono", "", 400, UiFaceStyle::Normal));
        assert_eq!(
            option.label,
            crate::i18n::message("appearance.regular").resolve()
        );
    }

    #[test]
    fn size_is_clamped_and_snapped() {
        assert_eq!(normalize_size(8.2), MIN_SIZE);
        assert_eq!(normalize_size(13.24), 13.0);
        assert_eq!(normalize_size(13.26), 13.5);
        assert_eq!(normalize_size(30.0), MAX_SIZE);
        assert_eq!(scale_for_size(DEFAULT_SIZE), 1.0);
    }
}
