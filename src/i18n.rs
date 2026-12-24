pub use flash_windows::catalog::{message, tr};

pub fn set(locale: &str) {
    let name = flash_windows::catalog::set(locale);
    gpui_kit::component::set_locale(name);
}
