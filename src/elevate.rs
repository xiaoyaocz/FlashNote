//! One-shot elevated file writer using a private overlapped named pipe and a
//! random 256-bit token. The main editor stays non-elevated and owns SQLite,
//! drafts, history snapshots and UI state; the elevated child only verifies the
//! target path/hash and performs the write before exiting immediately.
use crate::platform;
use flash_store::{WriteOp, WrittenMeta};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    process::ExitCode,
    ptr,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{
        ERROR_CANCELLED, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{
            CreateEventW, GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW, ResetEvent, WaitForMultipleObjects, WaitForSingleObject,
        },
    },
    UI::{
        Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS},
        WindowsAndMessaging::SW_HIDE,
    },
};

// `windows-sys` gates `SHELLEXECUTEINFOW` behind `Win32_System_Registry`, which
// is not enabled in the locked root manifest. Keep the exact x64 ABI locally.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(clippy::upper_case_acronyms)]
struct SHELLEXECUTEINFOW {
    cbSize: u32,
    fMask: u32,
    hwnd: HANDLE,
    lpVerb: *const u16,
    lpFile: *const u16,
    lpParameters: *const u16,
    lpDirectory: *const u16,
    nShow: i32,
    hInstApp: HANDLE,
    lpIDList: *mut core::ffi::c_void,
    lpClass: *const u16,
    hkeyClass: *mut core::ffi::c_void,
    dwHotKey: u32,
    hIconOrMonitor: *mut core::ffi::c_void,
    hProcess: HANDLE,
}

impl Default for SHELLEXECUTEINFOW {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<SHELLEXECUTEINFOW>() == 112);

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteExW(pExecInfo: *mut SHELLEXECUTEINFOW) -> i32;
}

const MAX_HEADER: usize = 64 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
const IO_CHUNK: usize = 64 * 1024;
const CONNECT_TIMEOUT_MS: u32 = 30_000;
const IO_TIMEOUT_MS: u32 = 60_000;
const TOKEN_HEX_LEN: usize = 64;
const PIPE_ID_HEX_LEN: usize = 32;

#[derive(Debug, Clone)]
pub enum ElevatedError {
    Cancelled,
    ContentChanged,
    ReadOnly,
    AlreadyExists,
    SharingViolation(String),
    StillDenied(String),
    Other(String),
}

impl std::fmt::Display for ElevatedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("已取消管理员授权"),
            Self::ContentChanged => f.write_str("磁盘内容已变化，请先比较差异"),
            Self::ReadOnly => f.write_str("目标文件为只读"),
            Self::AlreadyExists => f.write_str("目标文件已存在"),
            Self::SharingViolation(msg) | Self::StillDenied(msg) | Self::Other(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl std::error::Error for ElevatedError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WriteRequestHeader {
    op: WriteOp,
    bytes_len: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum ElevatedErrorKind {
    PermissionDenied,
    SharingViolation,
    ContentChanged,
    ReadOnly,
    AlreadyExists,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum WriteResponse {
    Ok(WrittenMeta),
    Err {
        kind: ElevatedErrorKind,
        os_code: Option<i32>,
        message: String,
    },
}

#[cfg(test)]
type TestHandler = Box<dyn Fn(&WriteOp, &[u8]) -> Result<WrittenMeta, ElevatedError> + Send + Sync>;

#[cfg(test)]
fn test_handler_slot() -> &'static std::sync::Mutex<Option<TestHandler>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<TestHandler>>> =
        std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
pub(crate) fn set_test_handler(
    handler: Option<impl Fn(&WriteOp, &[u8]) -> Result<WrittenMeta, ElevatedError> + Send + Sync + 'static>,
) {
    let mut slot = test_handler_slot().lock().unwrap();
    *slot = handler.map(|h| Box::new(h) as TestHandler);
}

fn pipe_name(pipe_id: &str) -> String {
    format!(r"\\.\pipe\FlashNote-Elevate-{pipe_id}")
}

fn is_hex(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn check_event(handle: HANDLE) -> io::Result<()> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn create_event() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    check_event(raw)?;
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn create_server_pipe(name: &str, user_sid: &str) -> io::Result<OwnedHandle> {
    // Allow both the launching user (split-token UAC) and Builtin
    // Administrators (over-the-shoulder UAC) to connect, while blocking remote clients.
    let sddl = platform::wide(&format!("D:P(A;;GA;;;{user_sid})(A;;GA;;;BA)"));
    let mut descriptor = ptr::null_mut();
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let raw = CreateNamedPipeW(
            platform::wide(name).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            IO_CHUNK as u32,
            IO_CHUNK as u32,
            100,
            &security,
        );
        let err = if raw == INVALID_HANDLE_VALUE {
            Some(io::Error::last_os_error())
        } else {
            None
        };
        LocalFree(descriptor);
        match err {
            Some(e) => Err(e),
            None => Ok(OwnedHandle::from_raw_handle(raw)),
        }
    }
}

fn wait_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    child: Option<HANDLE>,
    overlapped: &mut OVERLAPPED,
    timeout_ms: u32,
) -> Result<u32, ElevatedError> {
    let wait = unsafe {
        if let Some(proc_handle) = child {
            let handles = [event, proc_handle];
            WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms)
        } else {
            WaitForSingleObject(event, timeout_ms)
        }
    };
    let mut transferred = 0u32;
    if wait == WAIT_OBJECT_0 {
        let ok = unsafe { GetOverlappedResult(pipe, overlapped, &mut transferred, 0) };
        if ok == 0 {
            return Err(ElevatedError::Other(
                io::Error::last_os_error().to_string(),
            ));
        }
        return Ok(transferred);
    }
    // Always cancel and synchronously wait for completion before the stack
    // OVERLAPPED is dropped so the kernel cannot write to a dangling pointer.
    unsafe {
        CancelIoEx(pipe, overlapped);
        let _ = GetOverlappedResult(pipe, overlapped, &mut transferred, 1);
    }
    if child.is_some() && wait == WAIT_OBJECT_0 + 1 {
        Err(ElevatedError::Other("提权写入进程已提前退出".into()))
    } else if wait == WAIT_TIMEOUT {
        Err(ElevatedError::Other("等待提权写入进程超时".into()))
    } else {
        Err(ElevatedError::Other(
            io::Error::last_os_error().to_string(),
        ))
    }
}

fn connect_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    child: Option<HANDLE>,
    timeout_ms: u32,
) -> Result<(), ElevatedError> {
    let mut overlapped = OVERLAPPED {
        hEvent: event,
        ..Default::default()
    };
    unsafe {
        ResetEvent(event);
        if ConnectNamedPipe(pipe, &mut overlapped) != 0 {
            return Ok(());
        }
        let err = GetLastError();
        if err == ERROR_PIPE_CONNECTED {
            return Ok(());
        }
        if err != ERROR_IO_PENDING {
            return Err(ElevatedError::Other(
                io::Error::from_raw_os_error(err as i32).to_string(),
            ));
        }
    }
    let _ = wait_overlapped(pipe, event, child, &mut overlapped, timeout_ms)?;
    Ok(())
}

fn read_exact_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    child: Option<HANDLE>,
    mut buf: &mut [u8],
    timeout_ms: u32,
) -> Result<(), ElevatedError> {
    while !buf.is_empty() {
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut read_now = 0u32;
        let to_read = buf.len().min(IO_CHUNK) as u32;
        let ok = unsafe {
            ResetEvent(event);
            ReadFile(
                pipe,
                buf.as_mut_ptr(),
                to_read,
                &mut read_now,
                &mut overlapped,
            )
        };
        let n = if ok != 0 {
            read_now
        } else {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(ElevatedError::Other(
                    io::Error::from_raw_os_error(err as i32).to_string(),
                ));
            }
            wait_overlapped(pipe, event, child, &mut overlapped, timeout_ms)?
        };
        if n == 0 {
            return Err(ElevatedError::Other("提权写入通道意外断开".into()));
        }
        buf = &mut buf[n as usize..];
    }
    Ok(())
}

fn write_all_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    child: Option<HANDLE>,
    mut data: &[u8],
    timeout_ms: u32,
) -> Result<(), ElevatedError> {
    while !data.is_empty() {
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut written = 0u32;
        let chunk = data.len().min(IO_CHUNK) as u32;
        let ok = unsafe {
            ResetEvent(event);
            WriteFile(pipe, data.as_ptr(), chunk, &mut written, &mut overlapped)
        };
        let n = if ok != 0 {
            written
        } else {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(ElevatedError::Other(
                    io::Error::from_raw_os_error(err as i32).to_string(),
                ));
            }
            wait_overlapped(pipe, event, child, &mut overlapped, timeout_ms)?
        };
        if n == 0 {
            return Err(ElevatedError::Other("无法向提权写入通道发送数据".into()));
        }
        data = &data[n as usize..];
    }
    Ok(())
}

fn serve_session(
    pipe: HANDLE,
    event: HANDLE,
    child: Option<HANDLE>,
    expected_pid: Option<u32>,
    expected_token: &str,
    op: &WriteOp,
    bytes: &[u8],
) -> Result<WrittenMeta, ElevatedError> {
    connect_overlapped(pipe, event, child, CONNECT_TIMEOUT_MS)?;
    if let Some(pid) = expected_pid {
        let mut client_pid = 0u32;
        let ok = unsafe { GetNamedPipeClientProcessId(pipe, &mut client_pid) };
        if ok == 0 || client_pid != pid {
            return Err(ElevatedError::Other("无法验证提权写入进程身份".into()));
        }
    }
    let mut token_buf = [0u8; TOKEN_HEX_LEN];
    read_exact_overlapped(pipe, event, child, &mut token_buf, IO_TIMEOUT_MS)?;
    if token_buf != expected_token.as_bytes() {
        return Err(ElevatedError::Other("提权写入令牌校验失败".into()));
    }
    let header = serde_json::to_vec(&WriteRequestHeader {
        op: op.clone(),
        bytes_len: bytes.len() as u64,
    })
    .map_err(|e| ElevatedError::Other(e.to_string()))?;
    if header.len() > MAX_HEADER {
        return Err(ElevatedError::Other("写入请求头过大".into()));
    }
    write_all_overlapped(
        pipe,
        event,
        child,
        &(header.len() as u32).to_le_bytes(),
        IO_TIMEOUT_MS,
    )?;
    write_all_overlapped(pipe, event, child, &header, IO_TIMEOUT_MS)?;
    write_all_overlapped(pipe, event, child, bytes, IO_TIMEOUT_MS)?;

    let mut resp_len_buf = [0u8; 4];
    read_exact_overlapped(pipe, event, child, &mut resp_len_buf, IO_TIMEOUT_MS)?;
    let resp_len = u32::from_le_bytes(resp_len_buf) as usize;
    if resp_len == 0 || resp_len > MAX_RESPONSE {
        return Err(ElevatedError::Other("无效的提权写入响应".into()));
    }
    let mut resp_bytes = vec![0u8; resp_len];
    read_exact_overlapped(pipe, event, child, &mut resp_bytes, IO_TIMEOUT_MS)?;
    let response: WriteResponse =
        serde_json::from_slice(&resp_bytes).map_err(|e| ElevatedError::Other(e.to_string()))?;
    match response {
        WriteResponse::Ok(meta) => Ok(meta),
        WriteResponse::Err { kind, message, .. } => Err(match kind {
            ElevatedErrorKind::PermissionDenied => ElevatedError::StillDenied(message),
            ElevatedErrorKind::SharingViolation => ElevatedError::SharingViolation(message),
            ElevatedErrorKind::ContentChanged => ElevatedError::ContentChanged,
            ElevatedErrorKind::ReadOnly => ElevatedError::ReadOnly,
            ElevatedErrorKind::AlreadyExists => ElevatedError::AlreadyExists,
            ElevatedErrorKind::Other => ElevatedError::Other(message),
        }),
    }
}

/// Launch a one-shot elevated copy of the current executable to perform `op`.
/// Never calls `OpenProcessToken` on the elevated child (which fails across MIC).
pub fn write(op: &WriteOp, bytes: &[u8], hwnd: isize) -> Result<WrittenMeta, ElevatedError> {
    #[cfg(test)]
    if let Some(handler) = test_handler_slot().lock().unwrap().as_ref() {
        return handler(op, bytes);
    }
    if bytes.len() as u64 > flash_store::EDIT_LIMIT {
        return Err(ElevatedError::Other("文件过大，请使用大文件阅读模式".into()));
    }
    let user_sid =
        platform::current_user_sid().map_err(|e| ElevatedError::Other(e.to_string()))?;
    let pipe_id = Uuid::new_v4().simple().to_string();
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let name = pipe_name(&pipe_id);
    let pipe = create_server_pipe(&name, &user_sid)
        .map_err(|e| ElevatedError::Other(format!("无法创建提权通信管道：{e}")))?;
    let event = create_event().map_err(|e| ElevatedError::Other(e.to_string()))?;

    let exe = env::current_exe().map_err(|e| ElevatedError::Other(e.to_string()))?;
    let verb = platform::wide("runas");
    let file = platform::wide(&exe.to_string_lossy());
    let params = platform::wide(&format!("--elevated-save {pipe_id} {token}"));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
        hwnd: hwnd as _,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    let launched = unsafe { ShellExecuteExW(&mut sei) };
    if launched == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Err(ElevatedError::Cancelled);
        }
        return Err(ElevatedError::Other(format!(
            "无法启动管理员写入进程：{err}"
        )));
    }
    if sei.hProcess.is_null() {
        return Err(ElevatedError::Other("未能获取管理员写入进程句柄".into()));
    }
    let child = unsafe { OwnedHandle::from_raw_handle(sei.hProcess) };
    let expected_pid = unsafe { GetProcessId(child.as_raw_handle()) };
    let expected_pid = (expected_pid != 0).then_some(expected_pid);
    let result = serve_session(
        pipe.as_raw_handle(),
        event.as_raw_handle(),
        Some(child.as_raw_handle()),
        expected_pid,
        &token,
        op,
        bytes,
    );
    drop(pipe);
    unsafe {
        WaitForSingleObject(child.as_raw_handle(), 3_000);
    }
    result
}

fn process_image(pid: u32) -> io::Result<OsString> {
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let proc_handle = OwnedHandle::from_raw_handle(proc_handle);
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(proc_handle.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len)
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(OsString::from_wide(&buf[..len as usize]))
    }
}

fn same_image_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn classify_write_error(err: &anyhow::Error) -> WriteResponse {
    let message = format!("{err:#}");
    let os_code = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<io::Error>().and_then(|e| e.raw_os_error()));
    let kind = if flash_store::is_sharing_violation(err) {
        ElevatedErrorKind::SharingViolation
    } else if flash_store::is_permission_denied(err) {
        ElevatedErrorKind::PermissionDenied
    } else if message.contains("已变化") {
        ElevatedErrorKind::ContentChanged
    } else if message.contains("只读") {
        ElevatedErrorKind::ReadOnly
    } else if message.contains("已存在") {
        ElevatedErrorKind::AlreadyExists
    } else {
        ElevatedErrorKind::Other
    };
    WriteResponse::Err {
        kind,
        os_code,
        message,
    }
}

fn run_client_on_pipe(pipe_id: &str, token: &str, verify_elevation: bool) -> io::Result<()> {
    if !is_hex(pipe_id, PIPE_ID_HEX_LEN) || !is_hex(token, TOKEN_HEX_LEN) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid args"));
    }
    if verify_elevation && !platform::is_elevated() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not elevated",
        ));
    }
    let name = pipe_name(pipe_id);
    let mut pipe: File = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .open(name)?;

    let mut server_pid = 0u32;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server_pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let server_image = PathBuf::from(process_image(server_pid)?);
    let self_image = env::current_exe()?;
    if !same_image_path(&server_image, &self_image) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "server image mismatch",
        ));
    }

    pipe.write_all(token.as_bytes())?;
    pipe.flush()?;

    let mut header_len_buf = [0u8; 4];
    pipe.read_exact(&mut header_len_buf)?;
    let header_len = u32::from_le_bytes(header_len_buf) as usize;
    if header_len == 0 || header_len > MAX_HEADER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid header length",
        ));
    }
    let mut header_bytes = vec![0u8; header_len];
    pipe.read_exact(&mut header_bytes)?;
    let header: WriteRequestHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if header.bytes_len > flash_store::EDIT_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload exceeds limit",
        ));
    }
    let mut payload = vec![0u8; header.bytes_len as usize];
    pipe.read_exact(&mut payload)?;

    let response = match match &header.op {
        WriteOp::Replace {
            path,
            expected_hash,
        } => flash_store::elevated_replace(path, &payload, expected_hash),
        WriteOp::Create { path } => flash_store::elevated_create(path, &payload),
    } {
        Ok(meta) => WriteResponse::Ok(meta),
        Err(err) => classify_write_error(&err),
    };
    let resp_bytes = serde_json::to_vec(&response)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    pipe.write_all(&(resp_bytes.len() as u32).to_le_bytes())?;
    pipe.write_all(&resp_bytes)?;
    pipe.flush()?;
    Ok(())
}

/// Intercept `FlashNote.exe --elevated-save <pipe_id> <token>` before any UI,
/// SQLite, or single-instance setup runs.
pub fn maybe_run_from_args() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    let first = args.next()?;
    if first != "--elevated-save" {
        return None;
    }
    let (Some(pipe_id), Some(token), None) = (args.next(), args.next(), args.next()) else {
        return Some(ExitCode::FAILURE);
    };
    let (Some(pipe_id), Some(token)) = (pipe_id.to_str(), token.to_str()) else {
        return Some(ExitCode::FAILURE);
    };
    match run_client_on_pipe(pipe_id, token, true) {
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(_) => Some(ExitCode::FAILURE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, thread, time::Instant};

    fn make_pair() -> (String, String) {
        let pipe_id = Uuid::new_v4().simple().to_string();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        (pipe_id, token)
    }

    #[test]
    fn named_pipe_replace_create_and_conflicts() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let user_sid = platform::current_user_sid()?;

        // 1. Replace succeeds and returns metadata.
        let store = flash_store::Store::open(dir.path().join("Data"), dir.path().join("Notes"))?;
        let target = dir.path().join("hosts.test");
        fs::write(&target, b"old-data")?;
        let old_hash = store.load(&target)?.stamp.hash;
        let (pipe_id, token) = make_pair();
        let pipe = create_server_pipe(&pipe_name(&pipe_id), &user_sid)?;
        let event = create_event()?;
        let t_pipe = pipe_id.clone();
        let t_token = token.clone();
        let client = thread::spawn(move || run_client_on_pipe(&t_pipe, &t_token, false));
        let op = WriteOp::Replace {
            path: target.clone(),
            expected_hash: old_hash,
        };
        let meta = serve_session(
            pipe.as_raw_handle(),
            event.as_raw_handle(),
            None,
            Some(std::process::id()),
            &token,
            &op,
            b"new-data!",
        )?;
        client.join().unwrap()?;
        assert_eq!(meta.len, 9);
        assert_eq!(fs::read(&target)?, b"new-data!");

        // 2. Replace with stale hash returns ContentChanged and leaves file untouched.
        let (pipe_id, token) = make_pair();
        let pipe = create_server_pipe(&pipe_name(&pipe_id), &user_sid)?;
        let event = create_event()?;
        let t_pipe = pipe_id.clone();
        let t_token = token.clone();
        let client = thread::spawn(move || run_client_on_pipe(&t_pipe, &t_token, false));
        let err = serve_session(
            pipe.as_raw_handle(),
            event.as_raw_handle(),
            None,
            None,
            &token,
            &WriteOp::Replace {
                path: target.clone(),
                expected_hash: old_hash,
            },
            b"stale",
        )
        .unwrap_err();
        client.join().unwrap()?;
        assert!(matches!(err, ElevatedError::ContentChanged), "{err:?}");
        assert_eq!(fs::read(&target)?, b"new-data!");

        // 3. Create succeeds, second create returns AlreadyExists.
        let created = dir.path().join("new.ini");
        let (pipe_id, token) = make_pair();
        let pipe = create_server_pipe(&pipe_name(&pipe_id), &user_sid)?;
        let event = create_event()?;
        let t_pipe = pipe_id.clone();
        let t_token = token.clone();
        let client = thread::spawn(move || run_client_on_pipe(&t_pipe, &t_token, false));
        let meta = serve_session(
            pipe.as_raw_handle(),
            event.as_raw_handle(),
            None,
            None,
            &token,
            &WriteOp::Create {
                path: created.clone(),
            },
            b"a=b",
        )?;
        client.join().unwrap()?;
        assert_eq!(meta.len, 3);
        assert_eq!(fs::read(&created)?, b"a=b");

        let (pipe_id, token) = make_pair();
        let pipe = create_server_pipe(&pipe_name(&pipe_id), &user_sid)?;
        let event = create_event()?;
        let t_pipe = pipe_id.clone();
        let t_token = token.clone();
        let client = thread::spawn(move || run_client_on_pipe(&t_pipe, &t_token, false));
        let err = serve_session(
            pipe.as_raw_handle(),
            event.as_raw_handle(),
            None,
            None,
            &token,
            &WriteOp::Create {
                path: created.clone(),
            },
            b"other",
        )
        .unwrap_err();
        client.join().unwrap()?;
        assert!(matches!(err, ElevatedError::AlreadyExists), "{err:?}");
        assert_eq!(fs::read(&created)?, b"a=b");
        Ok(())
    }

    #[test]
    fn server_rejects_bad_token() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let user_sid = platform::current_user_sid()?;
        let (pipe_id, expected_token) = make_pair();
        let wrong_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let pipe = create_server_pipe(&pipe_name(&pipe_id), &user_sid)?;
        let event = create_event()?;
        let t_pipe = pipe_id.clone();
        let client = thread::spawn(move || run_client_on_pipe(&t_pipe, &wrong_token, false));
        let err = serve_session(
            pipe.as_raw_handle(),
            event.as_raw_handle(),
            None,
            None,
            &expected_token,
            &WriteOp::Create {
                path: dir.path().join("nope.txt"),
            },
            b"x",
        )
        .unwrap_err();
        drop(pipe);
        let _ = client.join();
        assert!(err.to_string().contains("令牌"), "{err:?}");
        assert!(!dir.path().join("nope.txt").exists());
        Ok(())
    }

    #[test]
    fn server_exits_promptly_when_child_terminates_without_connecting() -> anyhow::Result<()> {
        let user_sid = platform::current_user_sid()?;
        let (pipe_id, token) = make_pair();
        let pipe = create_server_pipe(&pipe_name(&pipe_id), &user_sid)?;
        let event = create_event()?;
        // Use an already-signaled manual-reset event to simulate a dead child handle.
        let fake_child = unsafe { CreateEventW(ptr::null(), 1, 1, ptr::null()) };
        check_event(fake_child)?;
        let fake_child = unsafe { OwnedHandle::from_raw_handle(fake_child) };
        let start = Instant::now();
        let err = serve_session(
            pipe.as_raw_handle(),
            event.as_raw_handle(),
            Some(fake_child.as_raw_handle()),
            None,
            &token,
            &WriteOp::Create {
                path: PathBuf::from(r"C:\never-written.txt"),
            },
            b"x",
        )
        .unwrap_err();
        assert!(start.elapsed().as_secs() < 2);
        assert!(err.to_string().contains("提前退出"), "{err:?}");
        Ok(())
    }
}
