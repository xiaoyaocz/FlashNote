//! Fluent surfaces and semantic colors shared by the shell, GPUI controls and editor.
use crate::{
    app::Settings,
    material::Material,
    system_color::{self, SystemColors},
};
use gpui_kit::{
    App, Global, Hsla, Rgba, SharedString, Window,
    component::{Theme, ThemeMode},
    font, px, rgb,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct Colors {
    pub main: Hsla,
    // Floating surfaces stay opaque. The workspace and cards composite over
    // the same DWM material as the title bar and notebook column.
    pub surface: Hsla,
    pub paper: Hsla,
    pub card: Hsla,
    pub selected: Hsla,
    pub tab: Hsla,
    pub track: Hsla,
    pub hint: Hsla,
    pub rail: Hsla,
    pub ink: Hsla,
    pub muted: Hsla,
    pub line: Hsla,
    pub stroke: Hsla,
    pub accent: Hsla,
    pub raw: Hsla,
    pub wash: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub fill: Hsla,
    pub fill_hover: Hsla,
    pub on_fill: Hsla,
    pub warn: Hsla,
    pub contrast: bool,
}
impl Global for Colors {}
pub fn colors(cx: &App) -> Colors {
    *cx.global::<Colors>()
}
pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let lerp = |a: f32, b: f32| a + (b - a) * amount;
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: 1.,
    }
    .into()
}
fn luminance(value: Hsla) -> f32 {
    let c = value.to_rgb();
    let linear = |x: f32| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}
fn ratio(a: Hsla, b: Hsla) -> f32 {
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
fn legible(base: Hsla, background: Hsla, ink: Hsla, minimum: f32) -> Hsla {
    // Preserve hue and the original color where possible. For very pale or
    // very dark user accents move only far enough to remain legible.
    for step in 0..=50 {
        let v = mix(base, ink, step as f32 / 50.);
        if ratio(v, background) >= minimum {
            return v;
        }
    }
    ink
}
impl Colors {
    pub fn control(self) -> Hsla {
        if self.contrast { self.main } else { self.hover }
    }
    pub fn control_hover(self) -> Hsla {
        if self.contrast {
            self.hover
        } else {
            self.pressed
        }
    }
    pub fn control_edge(self) -> Hsla {
        self.stroke
    }

    pub fn fill_pressed(self) -> Hsla {
        if self.contrast {
            self.fill
        } else {
            mix(self.fill, self.on_fill, 0.16)
        }
    }
    fn new(sys: SystemColors, dark: bool, contrast: bool, material: Material) -> Self {
        let raw = color(sys.accent);
        if sys.high_contrast {
            let (paper, text, highlight, highlight_text) = system_color::contrast_colors();
            let (main, ink, fill, on_fill) = (
                color(paper),
                color(text),
                color(highlight),
                color(highlight_text),
            );
            return Self {
                main,
                surface: main,
                card: main,
                paper: main,
                selected: mix(main, ink, 0.17),
                tab: main,
                track: main,
                hint: ink,
                rail: main,
                ink,
                muted: ink,
                line: ink,
                stroke: ink,
                accent: ink,
                raw: fill,
                wash: main,
                hover: mix(main, ink, 0.11),
                pressed: mix(main, ink, 0.17),
                fill,
                fill_hover: fill,
                on_fill,
                warn: ink,
                contrast: true,
            };
        }
        let [main, surface, rail, ink, warn] = if contrast {
            [0, 0, 0, 0xffffff, 0xffd84d]
        } else if dark {
            [0x18191b, 0x222326, 0x101012, 0xcdd0d5, 0xffb99b]
        } else {
            [0xffffff, 0xffffff, 0xf3f3f3, 0x1b1b1b, 0x9d3b00]
        }
        .map(color);
        let tone = |light: f32, night: f32| if dark { night } else { light };
        let neutral = |light, night| {
            if contrast {
                ink
            } else {
                ink.opacity(tone(light, night))
            }
        };
        // Arke's frame, paper and card layering, with local system accent and
        // contrast overrides. Acrylic needs more coverage than Mica.
        let paper = if contrast {
            main
        } else if material == Material::Solid {
            if dark { main } else { color(0xfbfbfb) }
        } else {
            let layer = if dark { color(0x1e1f22) } else { main };
            layer.opacity(if material == Material::Acrylic {
                tone(0.826, 0.681)
            } else {
                tone(0.70, 0.45)
            })
        };
        let tab = if dark && !contrast {
            mix(paper, ink, 0.07).opacity(paper.a)
        } else {
            paper
        };
        let state = |alpha| {
            if contrast {
                mix(main, ink, alpha * 2.)
            } else {
                ink.opacity(alpha)
            }
        };
        let wash = mix(surface, raw, if dark { 0.17 } else { 0.085 });
        let on_fill = color(if dark { 0 } else { 0xffffff });
        let accent_tone = color(if dark { sys.light1 } else { sys.dark1 });
        let accent = legible(accent_tone, wash, ink, 4.6);
        let fill = legible(accent_tone, on_fill, ink, 4.65);
        let fill_hover = legible(mix(fill, on_fill, 0.085), on_fill, ink, 4.55);
        Self {
            main,
            surface,
            rail,
            ink,
            muted: neutral(0.78, 0.77),
            hint: neutral(0.63, 0.58),
            line: neutral(0.10, 0.08),
            stroke: neutral(0.22, 0.16),
            paper,
            tab,
            track: if contrast {
                main
            } else if dark {
                color(0).opacity(0.22)
            } else {
                ink.opacity(0.06)
            },
            card: if contrast {
                main
            } else {
                color(0xffffff).opacity(tone(0.80, 0.045))
            },
            selected: state(tone(0.10, 0.11)),
            accent,
            raw,
            wash,
            fill,
            fill_hover,
            on_fill,
            warn,
            contrast,
            hover: state(0.045),
            pressed: state(0.08),
        }
    }
    fn apply(&self, t: &mut Theme, applied: Material, matches_desktop: bool) {
        let p = *self;
        let dark = t.is_dark();
        let c = &mut t.colors;
        // GPUI's Root reads tokens.background, synchronized by Theme::update.
        // Keep the editor and floating panels opaque for text contrast.
        c.background = if p.contrast {
            p.main
        } else {
            p.rail.opacity(applied.tint_opacity(matches_desktop, dark))
        };
        c.title_bar = p.rail.opacity(0.);
        c.title_bar_border = p.line;
        c.foreground = p.ink;
        c.muted_foreground = p.muted;
        c.muted = p.rail;
        c.border = p.line;
        c.input = p.stroke;
        c.popover = p.surface;
        c.popover_foreground = p.ink;
        c.primary = p.fill;
        c.primary_hover = p.fill_hover;
        c.primary_active = p.fill_hover;
        c.primary_foreground = p.on_fill;
        c.button_primary = p.fill;
        c.button_primary_hover = p.fill_hover;
        c.button_primary_active = p.fill_hover;
        c.button_primary_foreground = p.on_fill;
        c.ring = p.fill;
        c.caret = p.ink;
        c.accent = p.wash;
        c.accent_foreground = p.accent;
        c.sidebar = p.rail;
        c.sidebar_border = p.line;
        c.sidebar_foreground = p.ink;
        c.sidebar_accent = p.wash;
        c.sidebar_accent_foreground = p.accent;
        c.sidebar_primary = p.fill;
        c.sidebar_primary_foreground = p.on_fill;
        c.list = p.surface;
        c.list_active = p.wash;
        c.list_active_border = p.fill;
        c.list_highlight_foreground = p.accent;
        c.list_hover = p.hover;
        c.link = p.accent;
        c.link_hover = p.accent;
        c.link_active = p.accent;
        c.switch = p.muted;
        c.switch_thumb = p.on_fill;
        c.progress_bar = p.fill;
        c.slider_bar = p.fill;
        c.slider_thumb = p.fill;
        c.scrollbar_thumb = p.muted.opacity(if p.contrast { 1. } else { 0.6 });
        c.scrollbar_thumb_hover = p.muted;
        c.selection = if p.contrast {
            p.fill.opacity(0.38)
        } else {
            p.raw.opacity(if dark { 0.42 } else { 0.24 })
        };
        c.drag_border = p.fill;
        c.drop_target = p.wash;
        c.status_bar = p.paper;
        c.status_bar_border = p.line;
        c.tab_active = p.tab;
        c.tab_active_foreground = p.ink;
        let style = &mut Arc::make_mut(&mut t.highlight_theme).style;
        style.editor_background = Some(p.main);
        style.editor_foreground = Some(p.ink);
        style.editor_gutter_background = Some(p.main);
        style.editor_line_number = Some(p.muted);
        style.editor_active_line_number = Some(p.accent);
        style.editor_active_line = Some(mix(p.main, p.raw, if dark { 0.09 } else { 0.04 }));
        style.editor_invisible = Some(p.muted);
    }
}

pub fn ui_font(locale: &str) -> &'static str {
    match locale {
        "zh-CN" => "Microsoft YaHei UI",
        "zh-TW" => "Microsoft JhengHei UI",
        _ if flash_windows::supports_modern_integration() => "Segoe UI Variable Text",
        _ => "Segoe UI",
    }
}

// Portable settings can reference a font missing on this PC (notably
// Cascadia Mono on Windows 10). GPUI's generic fallback can be proportional.
// Use one monospace face for the editor and the HEX column labels, leaving
// the stored preference untouched.
fn code_font(w: &Window, configured: &str) -> SharedString {
    let system = w.text_system();
    let requested = font(configured.to_owned());
    let id = system.resolve_font(&requested);
    if system
        .get_font_for_id(id)
        .is_some_and(|face| crate::platform::font_matches(configured, &face.family))
    {
        requested.family
    } else {
        "Consolas".into()
    }
}

pub fn apply(cfg: &Settings, sys: SystemColors, w: &mut Window, cx: &mut App) {
    let contrast = sys.high_contrast || cfg.theme == 3;
    let mode = if sys.high_contrast {
        if luminance(color(system_color::contrast_colors().0)) < 0.25 {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    } else {
        match cfg.theme {
            1 => ThemeMode::Light,
            2 | 3 => ThemeMode::Dark,
            _ => w.appearance().into(),
        }
    };
    let matches_desktop = ThemeMode::from(w.appearance()) == mode;
    Theme::change(mode, Some(w), cx);
    let applied = cfg.material.apply(w, mode.is_dark(), contrast);
    let p = Colors::new(sys, mode.is_dark(), contrast, applied);
    cx.set_global(p);
    let mono = code_font(w, &cfg.code_font);
    Theme::update(cx, |t| {
        t.font_family = ui_font(&cfg.locale).into();
        t.mono_font_family = mono;
        t.mono_font_size = px(cfg.font_size);
        t.radius = px(4.);
        t.radius_lg = px(8.);
        cfg.display.apply(t);
        p.apply(t, applied, matches_desktop);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn material_tint_reaches_the_root_without_fading_editor_or_popovers(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                Theme::change(mode, None, cx);
                let p = Colors::new(
                    SystemColors::default(),
                    mode.is_dark(),
                    false,
                    Material::Mica,
                );
                for applied in [
                    Material::Mica,
                    Material::Acrylic,
                    Material::Solid,
                    Material::MicaAlt,
                ] {
                    Theme::update(cx, |t| p.apply(t, applied, true));
                    let theme = Theme::global(cx);
                    assert_eq!(
                        theme.tokens.background.color.a,
                        applied.tint_opacity(true, mode.is_dark())
                    );
                    assert_eq!(theme.highlight_theme.style.editor_background, Some(p.main));
                    assert_eq!(theme.popover.a, 1.);
                }
                let high = Colors::new(SystemColors::default(), true, true, Material::Solid);
                Theme::update(cx, |t| high.apply(t, Material::Acrylic, true));
                assert_eq!(Theme::global(cx).tokens.background.color, high.main);
            }
        });
    }

    #[test]
    fn surfaces_share_the_window_material_and_contrast_stays_opaque() {
        for dark in [false, true] {
            let palette = |material| Colors::new(SystemColors::default(), dark, false, material);
            let mica = palette(Material::Mica);
            let acrylic = palette(Material::Acrylic);
            let solid = palette(Material::Solid);
            assert_eq!(mica.paper, palette(Material::MicaAlt).paper);
            assert!(mica.paper.a < acrylic.paper.a && acrylic.paper.a < solid.paper.a);
            assert_eq!(solid.paper.a, 1.);
            assert_eq!(mica.main.a, 1.);
            assert_eq!(mica.surface.a, 1.);
            assert_eq!(mica.card.a, if dark { 0.045 } else { 0.80 });
            assert!(mica.line.a < mica.stroke.a && mica.stroke.a < 0.25);
            assert!(mica.hover.a < mica.pressed.a && mica.pressed.a < mica.selected.a);
            let high = Colors::new(SystemColors::default(), dark, true, Material::Acrylic);
            assert_eq!(
                [
                    high.card.a,
                    high.paper.a,
                    high.tab.a,
                    high.line.a,
                    high.ink.a
                ],
                [1.; 5]
            );
        }
    }

    #[test]
    fn accents_preserve_legibility_in_every_mode() {
        for accent in [
            0, 0xffffff, 0x0078d4, 0xffbc00, 0x8551d0, 0xb91d47, 0xff70c1, 0x001932, 0x02ae65,
        ] {
            let sys = SystemColors {
                accent,
                light1: accent,
                dark1: accent,
                high_contrast: false,
            };
            for (dark, contrast) in [(false, false), (true, false), (true, true)] {
                let p = Colors::new(sys, dark, contrast, Material::Mica);
                assert!(ratio(p.fill, p.on_fill) >= 4.50);
                assert!(ratio(p.fill_hover, p.on_fill) >= 4.50);
                assert!(ratio(p.accent, p.wash) >= 4.50);
                assert!(ratio(p.accent, p.main) >= 4.50);
                assert_eq!(p.raw, color(accent));
            }
        }
    }
}
