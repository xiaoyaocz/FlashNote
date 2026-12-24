//! Windows accent colors. WinRT calls the event handler on a worker thread.
//! Only the GPUI thread reads the palette and updates the application theme.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    UI::{
        Color,
        ViewManagement::{UIColorType, UISettings},
    },
    Win32::{
        Graphics::{
            Dwm::DwmGetColorizationColor,
            Gdi::{
                COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor,
            },
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
        },
    },
    core::IInspectable,
};

/// 24-bit sRGB values in 0xRRGGBB order, without alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemColors {
    pub accent: u32,
    pub dark1: u32,
    pub light1: u32,
    pub high_contrast: bool,
}

impl Default for SystemColors {
    fn default() -> Self {
        Self {
            accent: 0x0078d4,
            dark1: 0x005a9e,
            light1: 0x60cdff,
            high_contrast: false,
        }
    }
}

fn rgb(color: Color) -> u32 {
    u32::from_be_bytes([0, color.R, color.G, color.B])
}

fn from_colorref(value: u32) -> u32 {
    let [r, g, b, _] = value.to_le_bytes();
    u32::from_be_bytes([0, r, g, b])
}

/// Preserve the selected contrast theme's window and selection color pairs.
pub fn contrast_colors() -> (u32, u32, u32, u32) {
    // SAFETY: All indices are documented GetSysColor inputs. COLORREF is BGR.
    let get = |index| from_colorref(unsafe { GetSysColor(index) });
    (
        get(COLOR_WINDOW),
        get(COLOR_WINDOWTEXT),
        get(COLOR_HIGHLIGHT),
        get(COLOR_HIGHLIGHTTEXT),
    )
}

fn high_contrast() -> bool {
    let mut state = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: Both sizes describe the writable HIGHCONTRASTW passed to user32.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            state.cbSize,
            Some((&raw mut state).cast()),
            Default::default(),
        )
    };
    result.is_ok() && state.dwFlags.contains(HCF_HIGHCONTRASTON)
}

fn dwm_accent() -> Option<u32> {
    let mut argb = 0;
    let mut opaque = Default::default();
    // SAFETY: The two output parameters are valid until the call returns.
    unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }.ok()?;
    Some(argb & 0x00ff_ffff)
}

/// Prefer the system palette. DWM has a single ARGB color and no shade ramp.
/// Keep that hue for the contrast adjustments made by the theme layer.
pub fn read() -> SystemColors {
    let settings = UISettings::new().ok();
    let get = |kind| settings.as_ref()?.GetColorValue(kind).ok().map(rgb);
    let high_contrast = high_contrast();
    let Some(accent) = get(UIColorType::Accent).or_else(dwm_accent) else {
        return SystemColors {
            high_contrast,
            ..Default::default()
        };
    };
    SystemColors {
        accent,
        dark1: get(UIColorType::AccentDark1).unwrap_or(accent),
        light1: get(UIColorType::AccentLight1).unwrap_or(accent),
        high_contrast,
    }
}

/// A window owns its subscription. A change to accent alone does not trigger
/// GPUI's appearance event when Windows light/dark mode stays the same.
pub struct Watcher {
    subscription: Option<(UISettings, i64)>,
    changed: Arc<AtomicBool>,
    current: SystemColors,
    contrast: Option<(u32, u32, u32, u32)>,
    last_read: Instant,
}

impl Watcher {
    pub fn new() -> Self {
        let changed = Arc::new(AtomicBool::new(false));
        let dirty = changed.clone();
        let subscription = UISettings::new().ok().and_then(|settings| {
            let handler = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
                dirty.store(true, Ordering::Release);
                Ok(())
            });
            let token = settings.ColorValuesChanged(&handler).ok()?;
            Some((settings, token))
        });
        let current = read();
        Self {
            subscription,
            changed,
            current,
            contrast: current.high_contrast.then(contrast_colors),
            last_read: Instant::now(),
        }
    }

    pub fn current(&self) -> SystemColors {
        self.current
    }

    /// Coalesce background notifications. Recheck periodically even with a
    /// subscription: some desktop contrast changes do not raise WinRT events.
    pub fn poll(&mut self) -> bool {
        let interval = Duration::from_secs(if self.subscription.is_some() { 3 } else { 2 });
        if self.changed.load(Ordering::Acquire) || self.last_read.elapsed() >= interval {
            return self.refresh();
        }
        false
    }

    /// Recheck on activation too, covering suspended windows and missed events.
    pub fn refresh(&mut self) -> bool {
        self.changed.store(false, Ordering::Release);
        let next = read();
        self.last_read = Instant::now();
        let contrast = next.high_contrast.then(contrast_colors);
        let updated = self.current != next || self.contrast != contrast;
        self.contrast = contrast;
        self.current = next;
        updated
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some((settings, token)) = self.subscription.take() {
            let _ = settings.RemoveColorValuesChanged(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_alpha_without_swapping_red_and_blue() {
        assert_eq!(from_colorref(0x003412ab), 0xab1234);
        assert_eq!(
            rgb(Color {
                A: 0x80,
                R: 0xab,
                G: 0x12,
                B: 0x34
            }),
            0xab1234
        );
    }

    #[test]
    fn reads_the_native_palette_without_changing_windows() {
        let watcher = Watcher::new();
        let palette = watcher.current();
        eprintln!(
            "Windows accent #{:06x}, dark1 #{:06x}, light1 #{:06x}, high contrast {}, subscribed {}",
            palette.accent,
            palette.dark1,
            palette.light1,
            palette.high_contrast,
            watcher.subscription.is_some()
        );
        assert!(
            palette.accent <= 0xff_ffff
                && palette.dark1 <= 0xff_ffff
                && palette.light1 <= 0xff_ffff
        );
        if let Ok(settings) = UISettings::new()
            && let Ok(accent) = settings.GetColorValue(UIColorType::Accent)
        {
            assert_eq!(palette.accent, rgb(accent));
        }
    }

    #[test]
    fn event_refreshes_a_stale_palette_and_coalesces_duplicate_signals() {
        let mut watcher = Watcher::new();
        let before = watcher.current();
        watcher.current.accent = 0xff00_0000;
        watcher.changed.store(true, Ordering::Release);
        assert!(watcher.poll());
        assert_eq!(watcher.current(), before);
        watcher.changed.store(true, Ordering::Release);
        assert!(!watcher.poll());
        assert!(!watcher.poll());
    }

    #[test]
    fn calibration_recovers_missed_contrast_palette_changes_without_an_event() {
        let mut watcher = Watcher::new();
        // Model a stale contrast scheme without changing any OS preferences.
        watcher.contrast = Some((u32::MAX, 0, 0, 0));
        watcher.last_read -= Duration::from_secs(3);
        assert!(watcher.poll());
        assert_eq!(
            watcher.contrast,
            watcher.current.high_contrast.then(contrast_colors)
        );
        assert!(!watcher.poll());
    }
}
