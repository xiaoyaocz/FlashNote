//! Coordinate GPUI's DirectComposition clear color and the HWND's DWM backdrop.
use gpui_kit::{Window, WindowBackgroundAppearance as Background, component::Theme};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{
        DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TABBEDWINDOW,
        DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmGetWindowAttribute, DwmSetWindowAttribute,
    },
    UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, WS_EX_NOREDIRECTIONBITMAP},
};

#[derive(Serialize, Deserialize, Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Material {
    #[default]
    Mica,
    MicaAlt,
    Acrylic,
    Solid,
}

impl Material {
    // DWMWA_SYSTEMBACKDROP_TYPE was introduced in Windows 11 22H2.
    // The per-window DWM and high contrast checks still apply on newer builds.
    pub fn supports_backdrops() -> bool {
        Self::supports_build(flash_windows::windows_build_number())
    }

    fn supports_build(build: Option<u32>) -> bool {
        matches!(build, Some(22621..))
    }

    fn native(self) -> DWM_SYSTEMBACKDROP_TYPE {
        match self {
            Self::Mica => DWMSBT_MAINWINDOW,
            Self::MicaAlt => DWMSBT_TABBEDWINDOW,
            Self::Acrylic => DWMSBT_TRANSIENTWINDOW,
            Self::Solid => DWMSBT_NONE,
        }
    }

    fn resolve(self, contrast: bool, supported: bool) -> Self {
        if contrast || !supported {
            Self::Solid
        } else {
            self
        }
    }

    pub fn tint_opacity(self, matches_desktop: bool, dark: bool) -> f32 {
        match self {
            Self::Solid => 1.,
            // Protect foreground contrast when the OS flattens a backdrop to
            // a system color (e.g. battery saver) in the opposite theme.
            _ if !matches_desktop => 0.78,
            Self::Mica | Self::MicaAlt => {
                if dark {
                    0.50
                } else {
                    0.35
                }
            }
            Self::Acrylic => {
                if dark {
                    0.60
                } else {
                    0.48
                }
            }
        }
    }

    /// Returns the material actually applied. A temporary system limitation
    /// must not overwrite the user's saved preference.
    pub fn apply(self, window: &Window, dark: bool, contrast: bool) -> Self {
        let Some(hwnd) = handle(window) else {
            window.set_background_appearance(Background::Opaque);
            return Self::Solid;
        };
        set_dark(hwnd, dark);
        // gpui_platform_windows sets DWM dark mode *after* invoking the
        // appearance observer. Re-read the latest app theme after that event.
        window.on_next_frame(|w, cx| {
            if let Some(hwnd) = handle(w) {
                set_dark(hwnd, Theme::global(cx).is_dark());
            }
        });

        if !Self::supports_backdrops() {
            window.set_background_appearance(Background::Opaque);
            return Self::Solid;
        }

        // GPUI sets NOREDIRECTIONBITMAP exactly when DirectComposition is
        // in use. The fallback HWND swap chain ignores per-pixel alpha.
        // SAFETY: hwnd belongs to the live GPUI window on its UI thread.
        let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let composed = style & WS_EX_NOREDIRECTIONBITMAP.0 != 0;
        let current = backdrop(hwnd);
        let requested = self.resolve(contrast, composed && current.is_some());
        if requested != Self::Solid {
            // GPUI 0.3's Blurred/Transparent set a legacy accent policy that
            // competes with DWM. Its Mica paths both clear the swap chain to
            // transparent without an accent policy. Switch to native acrylic
            // on that surface before the first paint.
            if current != Some(requested.native()) {
                window.set_background_appearance(match requested {
                    Self::MicaAlt => Background::MicaAltBackdrop,
                    _ => Background::MicaBackdrop,
                });
                if requested == Self::Acrylic {
                    set_backdrop(hwnd, requested.native());
                }
            }
            if backdrop(hwnd) == Some(requested.native()) {
                return requested;
            }
        }
        // Opaque resets GPUI's alpha behavior but leaves its previous DWM
        // material in place. Explicitly remove it for solid and all fallbacks.
        window.set_background_appearance(Background::Opaque);
        if current.is_some() {
            set_backdrop(hwnd, DWMSBT_NONE);
        }
        Self::Solid
    }
}

fn handle(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
        _ => None,
    }
}

fn backdrop(hwnd: HWND) -> Option<DWM_SYSTEMBACKDROP_TYPE> {
    let mut value = DWMSBT_NONE;
    // SAFETY: DWM writes exactly one DWM_SYSTEMBACKDROP_TYPE into value.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw mut value).cast(),
            size_of_val(&value) as u32,
        )
    }
    .ok()?;
    Some(value)
}

fn set_backdrop(hwnd: HWND, value: DWM_SYSTEMBACKDROP_TYPE) {
    // SAFETY: DWM reads the supplied enum synchronously. The caller verifies
    // the result by querying the window, including changes made by GPUI.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const value).cast(),
            size_of_val(&value) as u32,
        )
    };
}

fn set_dark(hwnd: HWND, dark: bool) {
    let value = i32::from(dark);
    // SAFETY: DWMWA_USE_IMMERSIVE_DARK_MODE expects a 32-bit Win32 BOOL.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const value).cast(),
            size_of_val(&value) as u32,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Settings;

    #[test]
    fn native_backdrop_requires_windows_11_22h2() {
        for build in [None, Some(19045), Some(22000), Some(22620)] {
            assert!(!Material::supports_build(build));
        }
        for build in [22621, 26200] {
            assert!(Material::supports_build(Some(build)));
        }
    }

    #[test]
    fn material_settings_round_trip_and_choose_native_backdrops() {
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap().material,
            Material::Mica
        );
        for (material, native) in [
            (Material::Mica, 2),
            (Material::MicaAlt, 4),
            (Material::Acrylic, 3),
            (Material::Solid, 1),
        ] {
            let cfg = Settings {
                material,
                ..Default::default()
            };
            let saved = serde_json::to_vec(&cfg).unwrap();
            let loaded: Settings = serde_json::from_slice(&saved).unwrap();
            assert_eq!(loaded.material, material);
            assert_eq!(loaded.material.native().0, native);
        }
    }

    #[test]
    fn inaccessible_backdrops_and_high_contrast_use_opaque_surfaces() {
        for m in [Material::Mica, Material::MicaAlt, Material::Acrylic] {
            assert_eq!(m.resolve(false, true), m);
            for dark in [false, true] {
                assert!(m.tint_opacity(true, dark) < m.tint_opacity(false, dark));
                assert!(m.tint_opacity(false, dark) < 1.);
            }
            for (contrast, supported) in [(true, true), (false, false), (true, false)] {
                let applied = m.resolve(contrast, supported);
                assert_eq!(applied, Material::Solid);
                assert_eq!(applied.tint_opacity(true, true), 1.);
                assert_eq!(applied.tint_opacity(false, false), 1.);
            }
        }
    }
}
