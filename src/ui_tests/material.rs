use super::*;
use crate::material::Material;
use gpui_kit::VisualTestContext;

#[gpui_kit::test]
fn solid_background_has_no_picker_and_preserves_saved_material(cx: &mut TestAppContext) {
    use gpui_kit::{Context, IntoElement, Render, Window};

    struct SolidBackground(Entity<Desk>);
    impl Render for SolidBackground {
        fn render(&mut self, _: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
            self.0.update(c, |d, c| d.material_control(c, 360., false))
        }
    }

    let f = Fixture::start(cx);
    let window = cx.open_window(size(px(360.), px(100.)), |_, _| {
        SolidBackground(f.view.clone())
    });
    for locale in ["zh-CN", "zh-TW", "en"] {
        f.run(cx, Cmd::Locale(locale));
        cx.update_window(window.into(), |_, w, c| w.render_frame(c))
            .unwrap();
        if cfg!(debug_assertions) {
            let mut ui = VisualTestContext::from_window(window.into(), cx);
            assert!(ui.debug_bounds("material-solid").is_some());
            assert!(ui.debug_bounds("material-picker").is_none());
        }
        cx.update(|c| {
            let d = f.view.read(c);
            let saved = Settings::load(d.store.data_dir(), d.cfg.root.clone()).unwrap();
            assert_eq!(d.cfg.material, Material::Mica);
            assert_eq!(saved.material, Material::Mica);
        });
    }
}

#[gpui_kit::test]
fn changing_the_material_persists_without_reloading_the_document(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "200*100.0");
    f.key(cx, "ctrl-b");
    f.key(cx, "ctrl-,");
    let revision = cx.update(|c| f.view.read(c).tab().revision);
    if !Material::supports_backdrops() {
        f.run(cx, Cmd::Material(Material::Solid));
        f.run(cx, Cmd::Theme(1));
        cx.update(|c| {
            let d = f.view.read(c);
            let saved = Settings::load(d.store.data_dir(), d.cfg.root.clone()).unwrap();
            assert_eq!(saved.material, Material::Mica);
            assert_eq!(d.tab().revision, revision);
        });
        return;
    }
    for (key, expected) in [
        ("down", Material::MicaAlt),
        ("down", Material::Acrylic),
        ("end", Material::Solid),
        ("home", Material::Mica),
    ] {
        f.click_control(cx, "material-picker", (982., 316.));
        if cfg!(debug_assertions) {
            let mut ui = VisualTestContext::from_window(f.window.into(), cx);
            let trigger = ui.debug_bounds("material-picker").unwrap();
            let first = ui.debug_bounds("option-0").unwrap();
            let last = ui.debug_bounds("option-3").unwrap();
            assert!(first.top() >= trigger.bottom() && last.bottom() <= px(750.));
        }
        cx.update(|c| {
            let d = f.view.read(c);
            let combo = d.combo_box.as_ref().unwrap();
            assert_eq!(combo.id, "material-picker");
        });
        f.key(cx, key);
        f.key(cx, "enter");
        cx.update(|c| {
            let d = f.view.read(c);
            assert_eq!(d.cfg.material, expected);
            let reloaded = Settings::load(d.store.data_dir(), d.cfg.root.clone()).unwrap();
            assert_eq!(reloaded.material, expected);
            assert!(d.in_settings() && d.sidebar && d.combo_box.is_none());
            assert_eq!(d.tab().text(c), "200*100.0");
            assert_eq!(d.tab().revision, revision);
        });
    }
    f.click_control(cx, "material-picker", (982., 316.));
    f.key(cx, "end");
    f.key(cx, "escape");
    cx.update(|c| assert_eq!(f.view.read(c).cfg.material, Material::Mica));
}

#[gpui_kit::test]
fn smallest_docked_settings_fit_the_material_picker_in_all_languages(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.run(cx, Cmd::Sidebar);
    f.run(cx, Cmd::ShowSettings);
    let picker = Material::supports_backdrops();
    for locale in ["en", "zh-TW", "zh-CN"] {
        f.run(cx, Cmd::Locale(locale));
        if cfg!(debug_assertions) {
            let mut ui = VisualTestContext::from_window(f.window.into(), cx);
            let page = ui.debug_bounds("settings-page").unwrap();
            for id in [
                "nav-settings-content",
                "nav-settings-system",
                if picker {
                    "material-picker"
                } else {
                    "material-solid"
                },
            ] {
                let bounds = ui.debug_bounds(id).unwrap();
                assert!(
                    bounds.left() >= page.left()
                        && bounds.right() <= page.right()
                        && bounds.top() > page.top()
                        && bounds.bottom() < page.bottom()
                        && bounds.size.width >= px(24.),
                    "{id} {bounds:?} in {page:?}"
                );
            }
        }
        if picker {
            f.click_control(cx, "material-picker", (345., 364.));
            f.key(cx, "home");
            f.key(cx, "down");
            f.key(cx, "enter");
        }
        cx.update(|c| {
            let d = f.view.read(c);
            assert_eq!(d.cfg.locale, locale);
            assert_eq!(
                d.cfg.material,
                if picker {
                    Material::MicaAlt
                } else {
                    Material::Mica
                }
            );
        });
    }
}
