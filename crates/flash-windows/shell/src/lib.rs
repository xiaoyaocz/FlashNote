//! Explorer loads this DLL (or its COM surrogate), never the GUI or networking stack.
#![cfg(windows)]
use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
    sync::atomic::{AtomicUsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl},
            LibraryLoader::*,
            SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER},
        },
        UI::Shell::*,
    },
    core::{
        BOOL, Error, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result,
        implement, w,
    },
};

const CLSID: GUID = GUID::from_u128(0x818e7161_859c_4fc4_a61a_ddf12ef0d8b3);
static OBJECTS: AtomicUsize = AtomicUsize::new(0);
static LOCKS: AtomicUsize = AtomicUsize::new(0);

struct Lifetime;
impl Lifetime {
    fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::SeqCst);
    }
}

// Locate our own DLL, not explorer.exe or the surrogate executable.
fn executable() -> Result<PathBuf> {
    let mut module = HMODULE::default();
    let mut buf = vec![0u16; 32768];
    let len = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(DllGetClassObject as *const u16),
            &mut module,
        )?;
        GetModuleFileNameW(Some(module), &mut buf)
    } as usize;
    if len == 0 || len >= buf.len() {
        return Err(Error::from_thread());
    }
    let mut path = PathBuf::from(OsString::from_wide(&buf[..len]));
    path.set_file_name("FlashNote.exe");
    Ok(path)
}

fn paths(items: &IShellItemArray) -> Result<Vec<PathBuf>> {
    let count = unsafe { items.GetCount()? };
    let mut paths = Vec::new();
    for i in 0..count {
        unsafe {
            let item = items.GetItemAt(i)?;
            let value = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            if value.is_null() {
                return Err(E_INVALIDARG.into());
            }
            let path = OsString::from_wide(value.as_wide());
            CoTaskMemFree(Some(value.as_ptr().cast()));
            paths.push(PathBuf::from(path));
        }
    }
    if paths.is_empty() {
        return Err(E_INVALIDARG.into());
    }
    Ok(paths)
}

/// Normal selections use one launch. Split only at the CreateProcess UTF-16 limit.
/// Explorer supplies absolute file paths (no quotes, no trailing directory separators).
fn batches<'a>(exe: &Path, files: &'a [PathBuf]) -> Result<Vec<&'a [PathBuf]>> {
    const LIMIT: usize = 32767;
    let head = exe.as_os_str().encode_wide().count() + 8;
    let mut result = Vec::new();
    let mut offset = 0;
    let mut size = head;
    for (index, path) in files.iter().enumerate() {
        let n = path.as_os_str().encode_wide().count() + 3;
        if head + n > LIMIT {
            return Err(ERROR_FILENAME_EXCED_RANGE.to_hresult().into());
        }
        if size + n > LIMIT {
            result.push(&files[offset..index]);
            offset = index;
            size = head;
        }
        size += n;
    }
    if offset < files.len() {
        result.push(&files[offset..]);
    }
    Ok(result)
}

#[implement(IExplorerCommand)]
struct OpenCommand {
    _life: Lifetime,
}
impl IExplorerCommand_Impl for OpenCommand_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        unsafe { SHStrDupW(w!("使用FlashNote打开")) }
    }
    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        let icon = HSTRING::from(format!("{},0", executable()?.display()));
        unsafe { SHStrDupW(&icon) }
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        unsafe { SHStrDupW(w!("使用 FlashNote 分标签打开选中的文件")) }
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(CLSID)
    }
    fn GetState(&self, selection: Ref<IShellItemArray>, _: BOOL) -> Result<u32> {
        let Some(items) = selection.as_ref() else {
            return Ok(ECS_HIDDEN.0 as u32);
        };
        // Use Shell metadata only. No filesystem calls or process launches during menu layout.
        let hidden = unsafe {
            items.GetCount()? == 0
                || !items
                    .GetAttributes(SIATTRIBFLAGS_AND, SFGAO_FILESYSTEM)?
                    .contains(SFGAO_FILESYSTEM)
                || items
                    .GetAttributes(SIATTRIBFLAGS_OR, SFGAO_FOLDER)?
                    .contains(SFGAO_FOLDER)
        };
        Ok(if hidden { ECS_HIDDEN } else { ECS_ENABLED }.0 as u32)
    }
    fn Invoke(&self, selection: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        let files = paths(selection.ok()?)?;
        let exe = executable()?;
        for batch in batches(&exe, &files)? {
            Command::new(&exe)
                .arg("--")
                .args(batch)
                .spawn()
                .map_err(|e| Error::new(E_FAIL, format!("无法启动 FlashNote。{e}")))?;
        }
        Ok(())
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

#[implement(IClassFactory)]
struct Factory {
    _life: Lifetime,
}
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if object.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *object = null_mut();
        }
        if iid.is_null() {
            return Err(E_POINTER.into());
        }
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let action: IExplorerCommand = OpenCommand {
            _life: Lifetime::new(),
        }
        .into();
        unsafe { action.query(iid, object).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LOCKS.fetch_add(1, Ordering::SeqCst);
        } else {
            LOCKS
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .map_err(|_| Error::from_hresult(E_FAIL))?;
        }
        Ok(())
    }
}

/// # Safety
/// The caller must provide readable class/interface GUIDs and a writable COM out pointer.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
    }
    if clsid.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if unsafe { *clsid } != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = Factory {
        _life: Lifetime::new(),
    }
    .into();
    unsafe { factory.query(iid, out) }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::SeqCst) == 0 && LOCKS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exported_factory_produces_correct_command_and_releases_it() -> Result<()> {
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
        };
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let mut out = null_mut();
            assert_eq!(
                DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            DllGetClassObject(&CLSID, &IClassFactory::IID, &mut out).ok()?;
            let factory = IClassFactory::from_raw(out);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            let cmd: IExplorerCommand = factory.CreateInstance(None)?;
            let title = cmd.GetTitle(None)?;
            assert_eq!(title.to_string().unwrap(), "使用FlashNote打开");
            CoTaskMemFree(Some(title.as_ptr().cast()));
            assert_eq!(cmd.GetCanonicalName()?, CLSID);
            assert_eq!(cmd.GetState(None, false)?, ECS_HIDDEN.0 as u32);
            assert!(cmd.Invoke(None, None).is_err());
            // Exercise actual Shell-supplied metadata and path extraction. Do
            // not invoke a real editor or register a COM component in tests.
            let file = std::env::current_exe().unwrap();
            for (path, expected) in [
                (file.as_path(), ECS_ENABLED),
                (file.parent().unwrap(), ECS_HIDDEN),
            ] {
                let item: IShellItem =
                    SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
                let selection: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
                assert_eq!(cmd.GetState(&selection, false)?, expected.0 as u32);
                assert_eq!(paths(&selection)?, [path.to_path_buf()]);
            }
            factory.LockServer(true)?;
            drop(cmd);
            factory.LockServer(false)?;
            drop(factory);
            assert_eq!(DllCanUnloadNow(), S_OK);
            CoUninitialize();
        }
        Ok(())
    }

    #[test]
    fn selection_preserves_unicode_and_control_characters_in_order() -> Result<()> {
        let exe = executable()?;
        let selection = vec![
            PathBuf::from(r"C:\文档\空 格&%().txt"),
            PathBuf::from(r"C:\日志\🪲.log"),
        ];
        assert_eq!(batches(&exe, &selection)?.len(), 1);
        let many = selection
            .iter()
            .cycle()
            .take(2800)
            .cloned()
            .collect::<Vec<_>>();
        let parts = batches(&exe, &many)?;
        assert!(parts.len() > 1);
        assert_eq!(parts.concat(), many);
        Ok(())
    }
}
