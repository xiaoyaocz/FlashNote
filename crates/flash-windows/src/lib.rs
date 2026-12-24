//! Windows desktop integration for FlashNote (MSIX & Portable).
//! Loading this crate never writes to the registry. Explorer's separate COM server lives in shell/.
#![cfg(windows)]

mod associations;
pub mod catalog;
mod packages;
mod startup;
mod version;

pub use associations::{
    FORMAT_CATALOG, FormatAssociation, FormatGroup, FormatSpec, validate_custom_extension,
};
pub use startup::{
    STARTUP_TASK_ID, StartupState, open_startup_settings, set_startup, startup_status,
};
pub use version::{
    DESKTOP_REQUIREMENT, MIN_DESKTOP_BUILD, supports_desktop, supports_modern_integration,
    windows_build_number,
};

use windows::{
    Win32::UI::{
        Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellExecuteW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
    core::{HSTRING, PCWSTR, w},
};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

const EXE: &str = "FlashNote.exe";
pub const MENU_LABEL: &str = "使用FlashNote打开";
const STORE_MANAGED: &str = "商店版由 Windows 与 Microsoft Store 自动管理此集成项。";

pub fn current_package_full_name() -> Option<String> {
    packages::current_package_full_name()
}

pub fn is_packaged() -> bool {
    static PACKAGED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| packages::current_package_full_name().is_some());
    *PACKAGED
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub loaded: bool,
    pub packaged: bool,
    pub modern_menu: bool,
    pub formats: Vec<FormatAssociation>,
    pub owner_conflict: Option<String>,
    pub details: String,
}

fn hkcu() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn shell_changed() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

fn shell_open(target: &str) -> Result<(), String> {
    let _apartment = packages::Apartment::open()?;
    let url = HSTRING::from(target);
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &url,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as usize <= 32 {
        return Err(format!(
            "Windows 无法打开所选设置（错误 {}）",
            result.0 as usize
        ));
    }
    Ok(())
}

/// Query current Windows integration and file associations. Run on a background worker.
pub fn status() -> Status {
    let packaged = is_packaged();
    let current_exe = std::env::current_exe().ok();
    let (formats, owner_conflict) =
        associations::query_associations(packaged, current_exe.as_deref(), &hkcu());
    Status {
        loaded: true,
        packaged,
        modern_menu: packaged && supports_modern_integration(),
        formats,
        owner_conflict,
        details: String::new(),
    }
}

pub fn open_defaults() -> Result<(), String> {
    if supports_modern_integration() {
        if is_packaged() {
            if let Some(aumid) = packages::current_aumid() {
                let target = format!(
                    "ms-settings:defaultapps?registeredAUMID={}",
                    packages::percent_encode(&aumid)
                );
                return shell_open(&target);
            }
        } else if let Ok(exe) = std::env::current_exe()
            && let Some(root) = exe.parent()
            && associations::has_portable_registration(&hkcu(), root)
        {
            return shell_open("ms-settings:defaultapps?registeredAppUser=FlashNote");
        }
    }
    shell_open("ms-settings:defaultapps")
}

pub fn open_alias_settings() -> Result<(), String> {
    version::require_modern_integration()?;
    shell_open("ms-settings:appsfeatures-appexecutionalias")
        .or_else(|_| shell_open("ms-settings:appsfeatures"))
}

pub fn apply_associations(extensions: &[String]) -> Result<(), String> {
    if is_packaged() {
        return Err(STORE_MANAGED.into());
    }
    associations::apply_portable_associations(extensions)
}

pub fn clear_associations() -> Result<(), String> {
    if is_packaged() {
        return Err(STORE_MANAGED.into());
    }
    associations::clear_portable_associations()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_covers_every_builtin_format() {
        let s = status();
        assert!(s.loaded);
        assert!(!s.packaged);
        for spec in FORMAT_CATALOG {
            assert!(
                s.formats.iter().any(|f| f.extension == spec.extension),
                "missing {}",
                spec.extension
            );
        }
    }
}
