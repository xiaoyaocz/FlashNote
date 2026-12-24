use anyhow::{Context, Result, bail, ensure};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    ptr,
    sync::Arc,
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Security::Credentials::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

// Give background decoding, searches, and saves a fixed thread budget even
// when Explorer forwards hundreds of paths. No task may join the UI thread.
#[cfg(not(test))]
pub fn schedule(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send + 'static>;
    static WORK: std::sync::OnceLock<async_channel::Sender<Job>> = std::sync::OnceLock::new();
    let queue = WORK.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded::<Job>();
        for _ in 0..4 {
            let inbox = rx.clone();
            thread::spawn(move || {
                while let Ok(job) = inbox.recv_blocking() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            });
        }
        tx
    });
    let _ = queue.try_send(Box::new(job));
}

// GPUI's deterministic test executor rejects wakeups from OS threads.
// Results still travel through the production event queue.
#[cfg(test)]
pub fn schedule(job: impl FnOnce() + Send + 'static) {
    job()
}

/// Spawn a dedicated thread for UAC + elevated pipe I/O so it never stalls
/// the 4-thread worker pool used for file loading and search.
#[cfg(not(test))]
pub fn spawn_elevate(job: impl FnOnce() + Send + 'static) {
    let _ = thread::Builder::new()
        .name("flashnote-elevate".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        });
}

#[cfg(test)]
pub fn spawn_elevate(job: impl FnOnce() + Send + 'static) {
    job()
}

/// Spawn a dedicated thread for Piccc AI device login polling so waiting for
/// browser sign-in never stalls the 4-thread worker pool.
#[cfg(not(test))]
pub fn spawn_piccc_auth(job: impl FnOnce() + Send + 'static) {
    let _ = thread::Builder::new()
        .name("flashnote-piccc-auth".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        });
}

#[cfg(test)]
pub fn spawn_piccc_auth(job: impl FnOnce() + Send + 'static) {
    job()
}

#[cfg(test)]
static TEST_ELEVATED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(test)]
pub(crate) fn set_test_elevated(value: Option<bool>) {
    TEST_ELEVATED.store(
        match value {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        },
        std::sync::atomic::Ordering::SeqCst,
    );
}

pub fn is_elevated() -> bool {
    #[cfg(test)]
    match TEST_ELEVATED.load(std::sync::atomic::Ordering::SeqCst) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    static ELEVATED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ELEVATED.get_or_init(|| relay::current_is_elevated().unwrap_or(false))
}

pub fn current_user_sid() -> std::io::Result<String> {
    relay::current_user_sid()
}

pub fn storage() -> Result<(PathBuf, PathBuf)> {
    if let Some(dir) = env::var_os("FLASHNOTE_HOME").map(PathBuf::from) {
        return Ok((dir.join("Data"), dir.join("Notes")));
    }
    let exe = env::current_exe()?;
    let dir = exe.parent().context("无法定位程序目录")?;
    if dir.join("portable.flag").is_file() || dir.join("portable.txt").is_file() {
        return Ok((dir.join("Data"), dir.join("Notes")));
    }
    let home = PathBuf::from(env::var_os("USERPROFILE").context("无法定位用户目录")?);
    let data = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    Ok((data.join("FlashNote"), home.join("FlashNote").join("Notes")))
}

/// Normalize path separators for the current OS (on Windows, converts `/` to `\`)
/// while preserving drive letters, UNC prefixes, and relative segments.
pub fn normalize_path(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    path.components().collect()
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    // Keep pretty-printed settings without a WriteFile call for every token.
    // Flush errors must be observed before syncing and publishing the file.
    {
        let mut writer = std::io::BufWriter::new(&mut f);
        serde_json::to_writer_pretty(&mut writer, value)?;
        writer.flush()?;
    }
    f.as_file_mut().sync_all()?;
    f.persist(path)?;
    Ok(())
}

#[derive(Default, Serialize, Deserialize, Debug)]
pub struct Launch {
    pub files: Vec<PathBuf>,
    pub wait: bool,
    pub print: bool,
    pub quick: bool,
    pub silent: bool,
    pub line: Option<u32>,
    pub col: Option<u32>,
    #[serde(skip)]
    pub host: bool,
    #[serde(skip)]
    pub toggle_window: bool,
}
impl Launch {
    pub fn parse() -> Result<Self> {
        Self::parse_args(env::args_os().skip(1))
    }
    pub fn is_silent_only(&self) -> bool {
        self.silent
            && self.files.is_empty()
            && !self.quick
            && !self.wait
            && !self.print
            && !self.host
    }
    fn parse_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Self> {
        let mut args = args.into_iter().peekable();
        if args.peek().is_some_and(|v| v == "--wait-host") {
            args.next();
            ensure!(args.next().is_none(), "内部启动器不接受额外参数");
            return Ok(Self {
                host: true,
                ..Default::default()
            });
        }
        let mut explicit = false;
        let mut out = Self::default();
        while let Some(s) = args.next() {
            if !explicit {
                match s.to_str().unwrap_or_default() {
                    "--" => {
                        explicit = true;
                        continue;
                    }
                    "--wait" => {
                        out.wait = true;
                        continue;
                    }
                    "--quick" => {
                        out.quick = true;
                        continue;
                    }
                    "--silent" => {
                        out.silent = true;
                        continue;
                    }
                    "--print" | "/p" | "/P" => {
                        out.print = true;
                        continue;
                    }
                    "--line" | "--column" => {
                        let n = args
                            .next()
                            .context("缺少行列参数")?
                            .to_string_lossy()
                            .parse::<u32>()?;
                        if s == "--line" {
                            out.line = Some(n)
                        } else {
                            out.col = Some(n)
                        }
                        continue;
                    }
                    v if v.starts_with('-') || v.starts_with('/') && !v.starts_with("//") => {
                        bail!("未知参数 {v}。请用 -- 分隔选项和路径")
                    }
                    _ => (),
                }
            }
            out.files.push(std::path::absolute(s)?);
        }
        ensure!(!out.print || out.files.len() == 1, "打印请求需要一个文件");
        Ok(out)
    }
}

pub struct Incoming {
    pub launch: Launch,
    // Closing the last requested tab drops the final server handle. The
    // launching process then receives EOF, independent of other documents.
    pub wait: Option<Arc<File>>,
}

pub use relay::primary;

mod relay {
    use super::*;
    use std::{
        ffi::OsString,
        io,
        os::windows::{
            ffi::OsStringExt,
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        process::{Child, Command, Stdio},
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };
    use windows_sys::Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
            ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
        },
        Security::{Authorization::*, *},
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT,
        },
        System::{
            Pipes::*,
            Threading::{
                GetCurrentProcessId, OpenProcess, OpenProcessToken,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
    };

    const MAX_REQUEST: usize = 4 * 1024 * 1024;
    const START_TIMEOUT: Duration = Duration::from_secs(20);

    #[derive(Debug, PartialEq, Eq)]
    struct Identity {
        user: String,
        integrity: String,
        session: u32,
        elevation: u32,
        logon: (u32, i32),
        image: OsString,
    }

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    // Fixed-size token classes require their exact native structure size.
    fn token_data<T: Default>(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<T> {
        let mut data = T::default();
        let mut len = 0;
        unsafe {
            check(GetTokenInformation(
                token,
                class,
                (&raw mut data).cast(),
                size_of::<T>() as u32,
                &mut len,
            ))?;
        }
        Ok(data)
    }

    fn sid(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<String> {
        // SID_AND_ATTRIBUTES.Sid points into this buffer: it must not move
        // between GetTokenInformation and ConvertSidToStringSidW.
        let mut data = [0usize; 128];
        let mut len = 0;
        unsafe {
            check(GetTokenInformation(
                token,
                class,
                data.as_mut_ptr().cast(),
                size_of_val(&data) as u32,
                &mut len,
            ))?;
            let native = &*data.as_ptr().cast::<SID_AND_ATTRIBUTES>();
            let mut value = ptr::null_mut();
            check(ConvertSidToStringSidW(native.Sid, &mut value))?;
            let mut n = 0;
            while *value.add(n) != 0 {
                n += 1;
            }
            let result = String::from_utf16_lossy(std::slice::from_raw_parts(value, n));
            LocalFree(value.cast());
            Ok(result)
        }
    }

    pub(super) fn current_user_sid() -> io::Result<String> {
        unsafe {
            let mut token = ptr::null_mut();
            check(OpenProcessToken(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let token = OwnedHandle::from_raw_handle(token);
            sid(token.as_raw_handle(), TokenUser)
        }
    }

    pub(super) fn current_is_elevated() -> io::Result<bool> {
        unsafe {
            let mut token = ptr::null_mut();
            check(OpenProcessToken(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let token = OwnedHandle::from_raw_handle(token);
            Ok(token_data::<TOKEN_ELEVATION>(token.as_raw_handle(), TokenElevation)?.TokenIsElevated
                != 0)
        }
    }

    impl Identity {
        fn of(pid: u32) -> io::Result<Self> {
            unsafe {
                let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if process.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let process = OwnedHandle::from_raw_handle(process);
                let mut token = ptr::null_mut();
                check(OpenProcessToken(
                    process.as_raw_handle(),
                    TOKEN_QUERY,
                    &mut token,
                ))?;
                let token = OwnedHandle::from_raw_handle(token);
                let t = token.as_raw_handle();
                let mut path = vec![0u16; 32768];
                let mut len = path.len() as u32;
                check(QueryFullProcessImageNameW(
                    process.as_raw_handle(),
                    0,
                    path.as_mut_ptr(),
                    &mut len,
                ))?;
                let id = token_data::<TOKEN_STATISTICS>(t, TokenStatistics)?.AuthenticationId;
                Ok(Self {
                    user: sid(t, TokenUser)?,
                    integrity: sid(t, TokenIntegrityLevel)?,
                    session: token_data::<u32>(t, TokenSessionId)?,
                    elevation: token_data::<TOKEN_ELEVATION>(t, TokenElevation)?.TokenIsElevated,
                    logon: (id.LowPart, id.HighPart),
                    image: OsString::from_wide(&path[..len as usize]),
                })
            }
        }

        fn pipe_name(&self, data: &Path) -> String {
            use sha2::{Digest, Sha256};
            let key = format!(
                "{}|{}|{}|{}|{:?}|{}",
                self.user,
                self.integrity,
                self.session,
                self.elevation,
                self.logon,
                data.to_string_lossy().to_lowercase()
            );
            format!(r"\\.\pipe\FlashNote-{:x}", Sha256::digest(key.as_bytes()))
        }

        fn check_peer(&self, pipe: &File, server: bool) -> Result<u32> {
            let mut pid = 0;
            unsafe {
                check(if server {
                    GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid)
                } else {
                    GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid)
                })?;
            }
            ensure!(
                Self::of(pid)? == *self,
                "无法验证 FlashNote 实例的用户、会话、权限或程序路径"
            );
            Ok(pid)
        }

        fn listener(&self, name: &str, first: bool) -> io::Result<File> {
            // Owner-only DACL, no remote clients, and no inherited handles.
            let acl = wide(&format!("D:P(A;;GA;;;{})", self.user));
            let mut descriptor = ptr::null_mut();
            unsafe {
                check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    acl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    ptr::null_mut(),
                ))?;
                let security = SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor,
                    bInheritHandle: 0,
                };
                let flags = PIPE_ACCESS_DUPLEX
                    | if first {
                        FILE_FLAG_FIRST_PIPE_INSTANCE
                    } else {
                        0
                    };
                let raw = CreateNamedPipeW(
                    wide(name).as_ptr(),
                    flags,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    1024,
                    8192,
                    100,
                    &security,
                );
                let result = if raw == INVALID_HANDLE_VALUE {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(File::from_raw_handle(raw))
                };
                LocalFree(descriptor);
                result
            }
        }

        fn accept(&self, mut file: File, tx: &async_channel::Sender<Incoming>) -> Result<()> {
            self.check_peer(&file, false)?;
            let mut header = [0u8; 4];
            read_frame(&mut file, &mut header)?;
            let n = u32::from_le_bytes(header) as usize;
            ensure!(n > 0 && n <= MAX_REQUEST, "无效的打开请求");
            let mut bytes = vec![0; n];
            read_frame(&mut file, &mut bytes)?;
            let launch: Launch = serde_json::from_slice(&bytes)?;
            ensure!(
                launch.files.iter().all(|p| p.is_absolute())
                    && (!launch.print || launch.files.len() == 1)
            );
            let pipe = Arc::new(file);
            let wait = launch.wait.then(|| pipe.clone());
            // The GPUI receiver can disappear before the process finishes
            // tearing down. Zero explicitly means nothing was enqueued.
            let accepted = tx.send_blocking(Incoming { launch, wait }).is_ok();
            (&*pipe).write_all(&[u8::from(accepted)])?;
            Ok(())
        }
    }

    // A suspended client must not hold up later Explorer activations.
    // Once the request is acknowledged, --wait uses a normal blocking read.
    fn read_frame(pipe: &mut File, mut buffer: &mut [u8]) -> Result<()> {
        let start = Instant::now();
        while !buffer.is_empty() {
            let mut ready = 0;
            unsafe {
                check(PeekNamedPipe(
                    pipe.as_raw_handle(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut ready,
                    ptr::null_mut(),
                ))?;
            }
            if ready == 0 {
                ensure!(start.elapsed() < Duration::from_secs(5), "接收文档请求超时");
                thread::sleep(Duration::from_millis(3));
                continue;
            }
            let count = buffer.len().min(ready as usize);
            pipe.read_exact(&mut buffer[..count])?;
            buffer = &mut buffer[count..];
        }
        Ok(())
    }

    fn client(name: &str) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(name)
    }

    fn disconnected(err: &anyhow::Error) -> bool {
        err.downcast_ref::<io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
            ) || matches!(
                e.raw_os_error().map(|n| n as u32),
                Some(ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED)
            )
        })
    }

    fn claim_or_forward(identity: &Identity, name: &str, launch: &Launch) -> Result<Option<File>> {
        let mut host: Option<Child> = None;
        let mut closing = None;
        let started = Instant::now();
        loop {
            if !launch.wait {
                match identity.listener(name, true) {
                    Ok(server) => return Ok(Some(server)),
                    Err(e)
                        if matches!(
                            e.raw_os_error().map(|n| n as u32),
                            Some(ERROR_ACCESS_DENIED | ERROR_PIPE_BUSY)
                        ) =>
                    {
                        if launch.host {
                            return Ok(None);
                        }
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            match client(name) {
                Ok(file) => {
                    match identity.check_peer(&file, true) {
                        Ok(pid) if closing != Some(pid) => {
                            match forward(file, pid, launch) {
                                Ok(true) => return Ok(None),
                                // Retry only with a different owner. Never replay
                                // a print job if its delivery is ambiguous.
                                Ok(false) => closing = Some(pid),
                                Err(e) if !launch.print && disconnected(&e) => closing = Some(pid),
                                Err(e) => return Err(e),
                            }
                        }
                        Ok(_) => (),
                        Err(e) if disconnected(&e) => (),
                        Err(e) => return Err(e),
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if launch.wait && host.is_none() {
                        // Never give the child --wait or the requested files.
                        // It opens a normal window and receives the request
                        // from this proxy exactly once, just like warm starts.
                        host = Some(
                            Command::new(env::current_exe()?)
                                .arg("--wait-host")
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn()
                                .context("无法启动 FlashNote 主窗口")?,
                        );
                    }
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => (),
                Err(e) => return Err(e.into()),
            }
            if let Some(child) = host.as_mut()
                && let Some(status) = child.try_wait()?
            {
                ensure!(status.success(), "FlashNote 主进程启动失败（{status}）");
                host = None;
            }
            ensure!(
                started.elapsed() < START_TIMEOUT,
                "等待 FlashNote 主窗口超时"
            );
            thread::sleep(Duration::from_millis(32));
        }
    }

    fn forward(mut file: File, pid: u32, launch: &Launch) -> Result<bool> {
        unsafe {
            AllowSetForegroundWindow(pid);
        }
        let data = serde_json::to_vec(launch)?;
        ensure!(data.len() <= MAX_REQUEST, "包含过多路径");
        file.write_all(&(data.len() as u32).to_le_bytes())?;
        file.write_all(&data)?;
        let mut ack = [0u8; 1];
        read_frame(&mut file, &mut ack).context("主进程未确认打开请求")?;
        if ack[0] == 0 {
            return Ok(false);
        }
        ensure!(ack[0] == 1, "主进程未接受请求");
        if launch.wait {
            match file.read(&mut ack) {
                Ok(0) => (),
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => (),
                Err(e) => return Err(e.into()),
                Ok(_) => bail!("无效的文档关闭信号"),
            }
        }
        Ok(true)
    }

    pub struct Primary {
        name: String,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Primary {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = client(&self.name);
        }
    }

    pub fn primary(
        launch: &Launch,
        tx: async_channel::Sender<Incoming>,
    ) -> Result<Option<Primary>> {
        let identity = Identity::of(unsafe { GetCurrentProcessId() })?;
        let name = identity.pipe_name(&std::path::absolute(storage()?.0)?);
        let Some(mut listening) = claim_or_forward(&identity, &name, launch)? else {
            return Ok(None);
        };
        let primary = Primary {
            name: name.clone(),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let stop = primary.stop.clone();
        thread::Builder::new()
            .name("flashnote-activation".into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let connected =
                        unsafe { ConnectNamedPipe(listening.as_raw_handle(), ptr::null_mut()) }
                            != 0
                            || io::Error::last_os_error().raw_os_error()
                                == Some(ERROR_PIPE_CONNECTED as i32);
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    // Create the successor before releasing this instance, so a
                    // second process cannot claim the same primary slot in between.
                    let next = loop {
                        match identity.listener(&name, false) {
                            Ok(file) => break file,
                            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                                if stop.load(Ordering::Acquire) {
                                    return;
                                }
                                thread::sleep(Duration::from_millis(50));
                            }
                            Err(_) => return,
                        }
                    };
                    if connected {
                        let _ = identity.accept(listening, &tx);
                    }
                    listening = next;
                }
            })?;
        Ok(Some(primary))
    }
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn window_hwnd(window: &gpui_kit::Window) -> isize {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(hwnd) = handle.as_raw()
    {
        hwnd.hwnd.get()
    } else {
        0
    }
}
pub fn get_secret(name: &str) -> Result<String> {
    let target = wide(&format!("FlashNote/{name}"));
    unsafe {
        let mut p = ptr::null_mut();
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let bytes = if (*p).CredentialBlobSize == 0 {
            vec![]
        } else {
            std::slice::from_raw_parts((*p).CredentialBlob, (*p).CredentialBlobSize as usize)
                .to_owned()
        };
        CredFree(p as _);
        Ok(String::from_utf8(bytes)?)
    }
}
pub fn set_secret(name: &str, password: &str) -> Result<()> {
    let mut target = wide(&format!("FlashNote/{name}"));
    let mut user = wide("FlashNote");
    unsafe {
        if password.is_empty() {
            if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(1168) {
                    return Err(err.into());
                }
            }
        } else {
            let cred = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                UserName: user.as_mut_ptr(),
                CredentialBlobSize: password.len() as u32,
                CredentialBlob: password.as_ptr().cast_mut(),
                ..Default::default()
            };
            if CredWriteW(&cred, 0) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
    }
    Ok(())
}

pub fn topmost(window: &gpui_kit::Window, yes: bool) {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(hwnd) = handle.as_raw()
    {
        unsafe {
            SetWindowPos(
                hwnd.hwnd.get() as _,
                if yes { HWND_TOPMOST } else { HWND_NOTOPMOST },
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
}
pub fn reveal(path: &Path) -> Result<()> {
    std::process::Command::new("explorer.exe")
        .arg("/select,")
        .arg(normalize_path(path))
        .spawn()?;
    Ok(())
}

pub fn open_folder(path: &Path) -> Result<()> {
    std::process::Command::new("explorer.exe")
        .arg(normalize_path(path))
        .spawn()?;
    Ok(())
}

/// Safely open a local image file with the Windows default application.
/// Rejects URLs, UNC paths, symlinks/reparse points and non-image extensions.
pub fn open_external_image(path: &Path) -> Result<()> {
    let norm = normalize_path(path);
    #[cfg(windows)]
    {
        use std::path::Component;
        ensure!(
            matches!(
                norm.components().next(),
                Some(Component::Prefix(prefix)) if matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                )
            ),
            "仅支持打开本机图片文件"
        );
    }
    let meta = norm.symlink_metadata().context("找不到图片文件")?;
    ensure!(meta.is_file() && !meta.is_symlink(), "不支持的文件位置");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "不支持打开链接目标");
    }
    let ext = norm
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    ensure!(
        matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg"
        ),
        "不支持的文件类型"
    );
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let verb = wide("open");
        let file = wide(&norm.display().to_string());
        let rc = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        ensure!(rc as isize > 32, "未能使用系统默认应用打开图片");
        Ok(())
    }
    #[cfg(not(windows))]
    {
        bail!("仅在 Windows 上支持外部打开图片")
    }
}

enum HotkeyCmd {
    Sync {
        entries: Vec<(HotkeyKind, u32, u32)>,
        reply: std::sync::mpsc::SyncSender<Vec<(HotkeyKind, String)>>,
    },
    Shutdown,
}

const WM_APP_HOTKEY_SYNC: u32 = WM_APP + 1;

pub struct Hotkey {
    thread_id: u32,
    cmd_tx: std::sync::mpsc::Sender<HotkeyCmd>,
    join: Option<thread::JoinHandle<()>>,
}

impl Hotkey {
    pub fn start(tx: async_channel::Sender<Incoming>) -> Result<Self> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<HotkeyCmd>();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<u32>(1);
        let handle = thread::Builder::new()
            .name("flashnote-hotkeys".into())
            .spawn(move || unsafe {
                let mut msg = MSG::default();
                PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
                let tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
                let _ = ready_tx.send(tid);
                let mut registered: Vec<(HotkeyKind, i32)> = Vec::new();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == WM_HOTKEY {
                        let id = msg.wParam as i32;
                        let kind = registered
                            .iter()
                            .find(|(_, rid)| *rid == id)
                            .map(|(k, _)| *k);
                        if let Some(kind) = kind {
                            AllowSetForegroundWindow(
                                windows_sys::Win32::System::Threading::GetCurrentProcessId(),
                            );
                            let launch = match kind {
                                HotkeyKind::ToggleWindow => Launch {
                                    toggle_window: true,
                                    ..Default::default()
                                },
                                HotkeyKind::QuickNote => Launch {
                                    quick: true,
                                    ..Default::default()
                                },
                            };
                            if tx.send_blocking(Incoming { launch, wait: None }).is_err() {
                                break;
                            }
                        }
                    } else if msg.message == WM_APP_HOTKEY_SYNC {
                        let mut stop = false;
                        while let Ok(cmd) = cmd_rx.try_recv() {
                            match cmd {
                                HotkeyCmd::Sync { entries, reply } => {
                                    for (_, id) in registered.drain(..) {
                                        UnregisterHotKey(ptr::null_mut(), id);
                                    }
                                    let mut failed = Vec::new();
                                    for (kind, mods, vk) in entries {
                                        let id = match kind {
                                            HotkeyKind::ToggleWindow => 1i32,
                                            HotkeyKind::QuickNote => 2i32,
                                        };
                                        if RegisterHotKey(ptr::null_mut(), id, mods, vk) == 0 {
                                            failed.push((
                                                kind,
                                                "快捷键已被占用，请更换组合".to_owned(),
                                            ));
                                        } else {
                                            registered.push((kind, id));
                                        }
                                    }
                                    let _ = reply.send(failed);
                                }
                                HotkeyCmd::Shutdown => {
                                    stop = true;
                                }
                            }
                        }
                        if stop {
                            break;
                        }
                    }
                }
                for (_, id) in registered {
                    UnregisterHotKey(ptr::null_mut(), id);
                }
            })
            .context("热键线程启动失败")?;
        let thread_id = ready_rx.recv().context("热键线程启动失败")?;
        Ok(Self {
            thread_id,
            cmd_tx,
            join: Some(handle),
        })
    }

    pub fn sync(&self, entries: &[(HotkeyKind, u32, u32)]) -> Vec<(HotkeyKind, String)> {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        if self
            .cmd_tx
            .send(HotkeyCmd::Sync {
                entries: entries.to_vec(),
                reply: reply_tx,
            })
            .is_err()
        {
            return vec![(HotkeyKind::ToggleWindow, "热键线程已停止".to_owned())];
        }
        unsafe {
            PostThreadMessageW(self.thread_id, WM_APP_HOTKEY_SYNC, 0, 0);
        }
        reply_rx.recv().unwrap_or_default()
    }

    pub fn suspend(&self) {
        let _ = self.sync(&[]);
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(HotkeyCmd::Shutdown);
        if self.thread_id != 0 {
            unsafe {
                PostThreadMessageW(self.thread_id, WM_APP_HOTKEY_SYNC, 0, 0);
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemFont {
    pub name: String,
    pub aliases: Vec<String>,
    pub monospace: bool,
}

#[cfg(windows)]
fn is_known_monospace_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("mono")
        || lower.contains("consolas")
        || lower.contains("courier")
        || lower.contains("cascadia code")
        || lower.contains("fira code")
        || lower.contains("source code")
        || lower.contains("jetbrains")
        || lower.contains("iosevka")
        || lower.contains("hack")
        || lower.contains("menlo")
        || lower.contains("monaco")
        || lower.contains("lucida console")
        || lower.contains("inconsolata")
        || lower.contains("fixedsys")
        || lower.contains("terminal")
        || name.contains("等距")
        || name.contains("等宽")
}

#[cfg(windows)]
fn enumerate_system_fonts_gdi() -> Vec<SystemFont> {
    use std::collections::BTreeMap;
    use windows_sys::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, FIXED_PITCH, FONTENUMPROCW, GetDC, LOGFONTW,
        ReleaseDC, TEXTMETRICW,
    };

    #[derive(Default)]
    struct FontAcc {
        name: String,
        aliases: Vec<String>,
        monospace: bool,
    }

    unsafe extern "system" fn callback(
        lpelfe: *const LOGFONTW,
        _lpntme: *const TEXTMETRICW,
        font_type: u32,
        lparam: isize,
    ) -> i32 {
        // Ignore raster/device-only bitmap fonts if outline fonts exist; keep
        // TrueType (4) and also allow generic entries so monospace classics show up.
        if lpelfe.is_null() || lparam == 0 {
            return 1;
        }
        unsafe {
            let lf = &*lpelfe;
            let len = lf
                .lfFaceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(lf.lfFaceName.len());
            let name = String::from_utf16_lossy(&lf.lfFaceName[..len]).trim().to_owned();
            if name.is_empty() || name.starts_with('@') {
                return 1;
            }
            // Skip pure raster fonts (font_type == 1) unless explicitly useful.
            if font_type == 1 && !is_known_monospace_name(&name) {
                return 1;
            }
            let pitch_fixed = (lf.lfPitchAndFamily & 0x03) == FIXED_PITCH;
            let monospace = pitch_fixed || is_known_monospace_name(&name);
            let map = &mut *(lparam as *mut BTreeMap<String, FontAcc>);
            let key = name.to_lowercase();
            let entry = map.entry(key).or_insert_with(|| FontAcc {
                name: name.clone(),
                aliases: Vec::new(),
                monospace,
            });
            entry.monospace |= monospace;
            if entry.name != name && !entry.aliases.iter().any(|a| a.eq_ignore_ascii_case(&name)) {
                entry.aliases.push(name);
            }
        }
        1
    }

    let mut map: BTreeMap<String, FontAcc> = BTreeMap::new();
    unsafe {
        let hdc = GetDC(ptr::null_mut());
        if !hdc.is_null() {
            let lf = LOGFONTW {
                lfCharSet: DEFAULT_CHARSET,
                ..Default::default()
            };
            let proc: FONTENUMPROCW = Some(callback);
            EnumFontFamiliesExW(hdc, &lf, proc, (&raw mut map) as isize, 0);
            ReleaseDC(ptr::null_mut(), hdc);
        }
    }

    // Add common English<->Chinese aliases for popular Windows CJK fonts so
    // searching and matching work regardless of locale.
    const KNOWN_ALIASES: &[(&str, &str)] = &[
        ("Microsoft YaHei UI", "微软雅黑 UI"),
        ("Microsoft YaHei", "微软雅黑"),
        ("Microsoft JhengHei UI", "微軟正黑體 UI"),
        ("Microsoft JhengHei", "微軟正黑體"),
        ("SimSun", "宋体"),
        ("NSimSun", "新宋体"),
        ("SimHei", "黑体"),
        ("KaiTi", "楷体"),
        ("FangSong", "仿宋"),
        ("DengXian", "等线"),
        ("YouYuan", "幼圆"),
        ("LiSu", "隶书"),
        ("STSong", "华文宋体"),
        ("STHeiti", "华文黑体"),
        ("STKaiti", "华文楷体"),
        ("STFangsong", "华文仿宋"),
        ("STXihei", "华文细黑"),
        ("STZhongsong", "华文中宋"),
        ("STCaiyun", "华文彩云"),
        ("STHupo", "华文琥珀"),
        ("STLiti", "华文隶书"),
        ("STXingkai", "华文行楷"),
        ("STXinwei", "华文新魏"),
        ("FZShuTi", "方正舒体"),
        ("FZYaoTi", "方正姚体"),
    ];
    for &(en, zh) in KNOWN_ALIASES {
        let en_k = en.to_lowercase();
        let zh_k = zh.to_lowercase();
        let has_en = map.contains_key(&en_k);
        let has_zh = map.contains_key(&zh_k);
        if has_en
            && let Some(entry) = map.get_mut(&en_k)
            && !entry.aliases.iter().any(|a| a.eq_ignore_ascii_case(zh))
        {
            entry.aliases.push(zh.to_owned());
        }
        if has_zh
            && let Some(entry) = map.get_mut(&zh_k)
            && !entry.aliases.iter().any(|a| a.eq_ignore_ascii_case(en))
        {
            entry.aliases.push(en.to_owned());
        }
    }

    let mut fonts: Vec<SystemFont> = map
        .into_values()
        .map(|acc| SystemFont {
            name: acc.name,
            aliases: acc.aliases,
            monospace: acc.monospace,
        })
        .collect();
    fonts.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    fonts
}

pub fn system_fonts() -> &'static [SystemFont] {
    static FONTS: std::sync::OnceLock<Vec<SystemFont>> = std::sync::OnceLock::new();
    FONTS.get_or_init(|| {
        #[cfg(windows)]
        {
            enumerate_system_fonts_gdi()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    })
}

pub fn merge_system_fonts(dwrite_names: Vec<String>) -> Vec<SystemFont> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, SystemFont> = BTreeMap::new();
    for f in system_fonts() {
        map.insert(f.name.to_lowercase(), f.clone());
    }
    for name in dwrite_names {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.starts_with('@') {
            continue;
        }
        let key = trimmed.to_lowercase();
        let mono = is_known_monospace_name(trimmed);
        map.entry(key).or_insert_with(|| SystemFont {
            name: trimmed.to_owned(),
            aliases: Vec::new(),
            monospace: mono,
        });
    }
    // Deduplicate fonts that already appear as an alias of another font with the same base entry.
    let mut list: Vec<SystemFont> = map.into_values().collect();
    list.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    list
}

pub fn font_matches(configured: &str, actual: &str) -> bool {
    let a = configured.trim();
    let b = actual.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    system_fonts().iter().any(|f| {
        let match_a = f.name.eq_ignore_ascii_case(a)
            || f.aliases.iter().any(|al| al.eq_ignore_ascii_case(a));
        let match_b = f.name.eq_ignore_ascii_case(b)
            || f.aliases.iter().any(|al| al.eq_ignore_ascii_case(b));
        match_a && match_b
    })
}

#[cfg(test)]
mod font_tests {
    use super::system_fonts;

    #[test]
    fn enumerates_system_fonts_without_vertical_entries() {
        let fonts = system_fonts();
        if cfg!(windows) {
            assert!(!fonts.is_empty(), "expected installed system fonts");
            assert!(
                fonts.iter().all(|f| !f.name.starts_with('@')),
                "vertical @ fonts must be filtered out"
            );
            assert!(
                fonts
                    .iter()
                    .any(|f| f.name.eq_ignore_ascii_case("Consolas") && f.monospace),
                "Consolas should be detected as monospace"
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotkeyKind {
    ToggleWindow,
    QuickNote,
}

#[cfg(test)]
mod hotkey_tests {
    use super::{
        Hotkey, HotkeyKind, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_F23,
    };

    #[test]
    fn resident_hotkey_sync_suspend_and_resync_without_race() {
        let (tx, _rx) = async_channel::unbounded();
        let manager = Hotkey::start(tx).expect("start hotkey thread");
        let combo = (
            HotkeyKind::ToggleWindow,
            MOD_NOREPEAT | MOD_CONTROL | MOD_ALT | MOD_SHIFT,
            VK_F23 as u32,
        );
        for _ in 0..3 {
            let errs = manager.sync(&[combo]);
            assert!(errs.is_empty(), "unexpected errors: {errs:?}");
            manager.suspend();
        }
        let errs = manager.sync(&[combo]);
        assert!(errs.is_empty(), "unexpected errors after resync: {errs:?}");
        drop(manager);
    }

    #[test]
    fn silent_launch_flag_only_hides_without_explicit_target() {
        let silent = super::Launch::parse_args(["--silent".into()]).unwrap();
        assert!(silent.silent && silent.is_silent_only());

        let with_file = super::Launch::parse_args(["--silent".into(), "--".into(), "a.txt".into()])
            .unwrap();
        assert!(with_file.silent && !with_file.is_silent_only());

        let with_quick = super::Launch::parse_args(["--silent".into(), "--quick".into()]).unwrap();
        assert!(with_quick.silent && !with_quick.is_silent_only());

        let with_wait = super::Launch::parse_args(["--silent".into(), "--wait".into()]).unwrap();
        assert!(with_wait.silent && !with_wait.is_silent_only());
    }
}
