//! The application and setup helper share a desktop baseline. The optional
//! identity packages have their own, higher minimum in both Appx manifests.
use std::sync::LazyLock;
use windows::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::HANDLE,
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            SystemInformation::{IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, OSVERSIONINFOW},
            Threading::GetCurrentProcess,
        },
    },
    core::{BOOL, s, w},
};

pub const MIN_DESKTOP_BUILD: u32 = 19_045;
const MIN_MODERN_BUILD: u32 = 22_000;
pub const DESKTOP_REQUIREMENT: &str =
    "FlashNote 需要 Windows 10 22H2（内部版本 19045）或更高版本的 x64 系统。";
pub(crate) const MODERN_REQUIREMENT: &str = "新版右键菜单需要 Windows 11。";

pub fn windows_build_number() -> Option<u32> {
    static BUILD: LazyLock<Option<u32>> = LazyLock::new(|| {
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: info is a writable OSVERSIONINFOW with its documented size.
        // RtlGetVersion works without version-specific compatibility manifests.
        unsafe { RtlGetVersion(&mut info) }.ok().ok()?;
        (info.dwBuildNumber != 0).then_some(info.dwBuildNumber)
    });
    *BUILD
}

fn native_machine() -> Option<IMAGE_FILE_MACHINE> {
    // Resolve dynamically so an older installation can still invoke the
    // unregistration paths on a system predating IsWow64Process2.
    type Query =
        unsafe extern "system" fn(HANDLE, *mut IMAGE_FILE_MACHINE, *mut IMAGE_FILE_MACHINE) -> BOOL;
    let mut process = IMAGE_FILE_MACHINE::default();
    let mut native = IMAGE_FILE_MACHINE::default();
    // SAFETY: kernel32 remains loaded for the process lifetime. Query matches
    // the named export's ABI, and both output parameters are valid.
    unsafe {
        let kernel = GetModuleHandleW(w!("kernel32.dll")).ok()?;
        let address = GetProcAddress(kernel, s!("IsWow64Process2"))?;
        let query: Query = std::mem::transmute(address);
        query(GetCurrentProcess(), &mut process, &mut native)
            .as_bool()
            .then_some(native)
    }
}

fn desktop_supported(build: Option<u32>, machine: Option<IMAGE_FILE_MACHINE>) -> bool {
    matches!(build, Some(MIN_DESKTOP_BUILD..)) && machine == Some(IMAGE_FILE_MACHINE_AMD64)
}

pub fn supports_desktop() -> bool {
    desktop_supported(windows_build_number(), native_machine())
}

fn modern_supported(build: Option<u32>) -> bool {
    matches!(build, Some(MIN_MODERN_BUILD..))
}

pub fn supports_modern_integration() -> bool {
    modern_supported(windows_build_number())
}

pub(crate) fn require_modern_integration() -> Result<(), String> {
    if supports_modern_integration() {
        Ok(())
    } else {
        Err(MODERN_REQUIREMENT.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386,
    };

    #[test]
    fn desktop_and_package_build_boundaries_are_distinct() {
        for (build, desktop, modern) in [
            (None, false, false),
            (Some(7601), false, false),
            (Some(19044), false, false),
            (Some(19045), true, false),
            (Some(21999), true, false),
            (Some(22000), true, true),
            (Some(26200), true, true),
        ] {
            assert_eq!(
                desktop_supported(build, Some(IMAGE_FILE_MACHINE_AMD64)),
                desktop
            );
            assert_eq!(modern_supported(build), modern);
        }
        for machine in [
            None,
            Some(IMAGE_FILE_MACHINE_ARM64),
            Some(IMAGE_FILE_MACHINE_I386),
        ] {
            assert!(!desktop_supported(Some(26200), machine));
        }
    }

    #[test]
    fn native_version_queries_work_on_the_test_host() {
        let build = windows_build_number().unwrap();
        assert!(build > 0);
        let machine = native_machine().unwrap();
        assert_eq!(
            supports_desktop(),
            build >= 19045 && machine == IMAGE_FILE_MACHINE_AMD64
        );
        assert_eq!(supports_modern_integration(), build >= 22000);
    }
}
