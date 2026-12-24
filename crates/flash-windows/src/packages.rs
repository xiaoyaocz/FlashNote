//! Runtime package identity helpers for MSIX installs and WinRT apartment guards.
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentPackageFullName(
        package_full_name_length: *mut u32,
        package_full_name: *mut u16,
    ) -> i32;
    fn GetCurrentApplicationUserModelId(
        application_user_model_id_length: *mut u32,
        application_user_model_id: *mut u16,
    ) -> i32;
}

fn query_identity_string(query: unsafe extern "system" fn(*mut u32, *mut u16) -> i32) -> Option<String> {
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    let mut len: u32 = 0;
    // SAFETY: Passing null with length 0 queries the required buffer length.
    let rc = unsafe { query(&mut len, std::ptr::null_mut()) };
    if rc != ERROR_INSUFFICIENT_BUFFER || len == 0 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` has capacity `len` UTF-16 code units.
    let rc = unsafe { query(&mut len, buf.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let name = String::from_utf16_lossy(&buf[..end]);
    (!name.is_empty()).then_some(name)
}

/// Returns the current MSIX package full name when running with package identity
/// (e.g., installed from Microsoft Store or sideloaded MSIX). Returns `None` for
/// portable runs.
pub(crate) fn current_package_full_name() -> Option<String> {
    query_identity_string(GetCurrentPackageFullName)
}

/// Returns the current Application User Model ID (AUMID) when running with
/// package identity. Used to deep-link into Windows 11 Default Apps settings.
pub(crate) fn current_aumid() -> Option<String> {
    query_identity_string(GetCurrentApplicationUserModelId)
}

/// RFC 3986 percent-encoding for URI query values (keeps `A-Z a-z 0-9 - _ . ~`).
pub(crate) fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

// Don't uninitialize COM owned by a GUI thread if a caller is already in an STA.
pub(crate) struct Apartment(bool);
impl Apartment {
    pub(crate) fn open() -> Result<Self, String> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self(true)),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self(false)),
            Err(e) => Err(e.to_string()),
        }
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { RoUninitialize() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encode_escapes_aumid_separator_and_utf8() {
        assert_eq!(
            percent_encode("Publisher.FlashNote_8wekyb3d8bbwe!FlashNote"),
            "Publisher.FlashNote_8wekyb3d8bbwe%21FlashNote"
        );
        assert_eq!(percent_encode("A-Z_0.9~"), "A-Z_0.9~");
        assert_eq!(percent_encode("a b"), "a%20b");
    }

    #[test]
    fn unpackaged_test_host_has_no_package_identity() {
        assert!(current_package_full_name().is_none());
        assert!(current_aumid().is_none());
    }
}
