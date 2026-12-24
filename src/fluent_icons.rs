//! Windows symbols use the same foreground as their surrounding command.
//! See https://learn.microsoft.com/windows/apps/design/iconography/segoe-fluent-icons-font
use gpui_kit::*;
use std::{
    collections::HashMap,
    sync::{LazyLock, OnceLock},
};

struct Symbol {
    text: &'static str,
    family: OnceLock<Option<&'static str>>,
}

// Only use symbols with a matching meaning. Commands such as "unlink" and
// "archive" keep their existing vector artwork rather than a similar glyph.
const GLYPHS: &[(&str, &str)] = &[
    ("menu", "\u{e700}"),       // GlobalNavButton
    ("panel-left", "\u{e90c}"), // DockLeft
    ("plus", "\u{e710}"),       // Add
    ("x", "\u{e711}"),          // Cancel
    ("ellipsis", "\u{e712}"),   // More
    ("settings", "\u{e713}"),
    ("pin", "\u{e718}"),
    ("link", "\u{e71b}"),
    ("search", "\u{e721}"),
    ("refresh-cw", "\u{e72c}"),
    ("star", "\u{e734}"),         // FavoriteStar
    ("square", "\u{e739}"),       // Checkbox
    ("square-check", "\u{e73a}"), // CheckboxComposite
    ("check", "\u{e73e}"),
    ("arrow-up", "\u{e74a}"),
    ("arrow-down", "\u{e74b}"),
    ("trash", "\u{e74d}"),
    ("save", "\u{e74e}"),
    ("cloud", "\u{e753}"),
    ("chevron-down", "\u{e70d}"),
    ("chevron-up", "\u{e70e}"),
    ("chevron-left", "\u{e76b}"),
    ("chevron-right", "\u{e76c}"),
    ("chevrons-left", "\u{e892}"),  // Previous
    ("chevrons-right", "\u{e893}"), // Next
    ("redo-2", "\u{e7a6}"),
    ("undo-2", "\u{e7a7}"),
    ("file-text", "\u{e7c3}"),        // Page
    ("file-plus", "\u{ea1a}"),        // PageAdd
    ("file-code", "\u{e943}"),        // Code
    ("logs", "\u{e9f9}"),             // ReportDocument
    ("rotate-ccw-clock", "\u{e81c}"), // History
    ("clock-3", "\u{e917}"),
    ("folder-open", "\u{e838}"),
    ("folder", "\u{e8b7}"),
    ("columns-2", "\u{e89a}"),     // TwoPage
    ("list-tree", "\u{e8a4}"),     // Bookmarks
    ("file-input", "\u{e8b5}"),    // Import
    ("notebook-text", "\u{e8f1}"), // Library
    ("zap", "\u{e945}"),           // LightningBolt
    ("circle-dashed", "\u{ea3a}"), // CircleRing
    ("circle-check", "\u{f13e}"),  // StatusCircleCheckmark
    ("circle-alert", "\u{f13c}"),  // StatusCircleExclamation
    ("sparkles", "\u{eab7}"),      // ChatSparkle on recent Windows 11 builds
    ("image", "\u{e91b}"),         // Photo2
    ("copy", "\u{e8c8}"),          // Copy
    ("download", "\u{e896}"),      // Download
];

static SYMBOLS: LazyLock<HashMap<&'static str, Symbol>> = LazyLock::new(|| {
    GLYPHS
        .iter()
        .map(|&(name, text)| {
            (
                name,
                Symbol {
                    text,
                    family: OnceLock::new(),
                },
            )
        })
        .collect()
});

impl Symbol {
    fn family(&self, window: &Window) -> Option<&'static str> {
        // Windows builds differ in glyph coverage. DirectWrite can substitute
        // another font or return glyph zero even if a family resolves. Check
        // both once per symbol, including native MDL2 on Windows 10.
        *self.family.get_or_init(|| {
            let system = window.text_system();
            ["Segoe Fluent Icons", "Segoe MDL2 Assets"]
                .into_iter()
                .find(|&family| {
                    let font = font(family);
                    let id = system.resolve_font(&font);
                    if !system
                        .get_font_for_id(id)
                        .is_some_and(|face| face.family == family)
                    {
                        return false;
                    }
                    let run = TextRun {
                        len: self.text.len(),
                        font,
                        color: window.text_style().color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = system.shape_line(self.text.into(), px(16.), &[run], None);
                    line.runs.first().is_some_and(|run| {
                        run.font_id == id && run.glyphs.first().is_some_and(|glyph| glyph.id.0 != 0)
                    })
                })
        })
    }
}

#[derive(IntoElement)]
struct Icon {
    name: SharedString,
    size: Pixels,
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        if let Some(symbol) = SYMBOLS.get(self.name.as_ref())
            && let Some(family) = symbol.family(window)
        {
            return div()
                .flex_shrink_0()
                .font_family(family)
                .font_weight(FontWeight::NORMAL)
                .text_size(self.size)
                .line_height(self.size)
                .child(symbol.text)
                .into_any_element();
        }
        // GPUI's Svg checks its own text color when painting, so explicitly
        // copy the resolved parent color for hover, selected and disabled states.
        svg()
            .path(format!("icons/{}.svg", self.name))
            .size(self.size)
            .text_color(window.text_style().color)
            .into_any_element()
    }
}

pub fn icon(name: &str, size: f32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(size))
        .child(Icon {
            name: name.to_owned().into(),
            size: px(size),
        })
}

#[cfg(test)]
mod tests {
    use super::{GLYPHS, SYMBOLS};

    #[test]
    fn windows_icons_use_single_unique_symbols_and_have_svg_fallbacks() {
        use gpui_kit::AssetSource;
        let assets = gpui_kit::assets::AllAssets;
        assert_eq!(SYMBOLS.len(), GLYPHS.len());
        let mut seen = std::collections::HashSet::new();
        for &(name, glyph) in GLYPHS {
            assert_eq!(glyph.chars().count(), 1, "{name}");
            assert!(seen.insert(glyph), "duplicate glyph for {name}");
            let path = format!("icons/{name}.svg");
            assert!(assets.load(&path).unwrap().is_some(), "{name}");
        }
        // These commands have no exact counterpart in Segoe Fluent Icons.
        for name in [
            "text-wrap",
            "archive",
            "archive-restore",
            "inbox",
            "file-type",
            "unlink",
            "rotate-ccw",
        ] {
            assert!(
                assets.load(&format!("icons/{name}.svg")).unwrap().is_some(),
                "{name}"
            );
        }
    }
}
