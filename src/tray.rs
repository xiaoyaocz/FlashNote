//! The notification icon owns a small hidden Win32 window. Its thread handles
//! the modal native menu and sends requests back to the GPUI event loop.
use crate::i18n::tr;
use anyhow::{Result, ensure};
use async_channel::Sender;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, OnceCell},
    io,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Show,
    New,
    Library,
    Open,
    Quit,
    Unavailable,
}

const ITEMS: [(Action, &str); 5] = [
    (Action::Show, "打开 FlashNote"),
    (Action::New, "新建笔记"),
    (Action::Library, "打开笔记…"),
    (Action::Open, "打开文件…"),
    (Action::Quit, "退出 FlashNote"),
];
const ICON_ID: u32 = 1;
const CALLBACK: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
const STOP: u32 = WM_APP + 3;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

pub struct Tray {
    hwnd: usize,
    alive: Arc<AtomicBool>,
    show_shortcut: Arc<Mutex<String>>,
    done: mpsc::Receiver<()>,
}

impl Tray {
    pub fn start(tx: Sender<Action>, show_shortcut: String) -> Result<Self> {
        let alive = Arc::new(AtomicBool::new(false));
        let running = alive.clone();
        let shortcut = Arc::new(Mutex::new(show_shortcut));
        let shortcut_owner = shortcut.clone();
        let (start, ready) = mpsc::sync_channel(0);
        let (finished, done) = mpsc::channel();
        thread::Builder::new()
            .name("FlashNote tray".into())
            .spawn(move || {
                match Owner::create(tx.clone(), shortcut_owner) {
                    Err(err) => {
                        let _ = start.send(Err(err));
                    }
                    Ok(owner) => {
                        let hwnd = owner.icon.hWnd as usize;
                        OWNER.with(|cell| {
                            let owner = cell.get_or_init(|| owner);
                            running.store(true, Ordering::Release);
                            if start.send(Ok(hwnd)).is_ok() {
                                // The thread also receives TaskbarCreated broadcasts after
                                // Explorer restarts. This requires a top-level window.
                                let mut msg = MSG::default();
                                unsafe {
                                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                                        TranslateMessage(&msg);
                                        DispatchMessageW(&msg);
                                    }
                                }
                                if running.swap(false, Ordering::AcqRel) {
                                    // The message loop stopped unexpectedly. The app must
                                    // restore a hidden editor so the user can still exit.
                                    let _ = tx.try_send(Action::Unavailable);
                                }
                            }
                            unsafe {
                                Shell_NotifyIconW(NIM_DELETE, &owner.icon);
                                DestroyWindow(owner.icon.hWnd);
                            }
                        });
                    }
                }
                let _ = finished.send(());
            })?;
        // Never hide the last editor until the shell has acknowledged the icon.
        // The rendezvous channel also cancels a late startup after a timeout.
        let hwnd = ready.recv_timeout(Duration::from_secs(2))??;
        Ok(Self {
            hwnd,
            alive,
            show_shortcut: shortcut,
            done,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn refresh(&self, show_shortcut: &str) {
        if let Ok(mut current) = self.show_shortcut.lock() {
            *current = show_shortcut.to_owned();
        }
        if self.is_alive() {
            unsafe {
                PostMessageW(self.hwnd as HWND, REFRESH, 0, 0);
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if self.alive.swap(false, Ordering::AcqRel) {
            unsafe {
                // TrackPopupMenuEx runs its own nested message loop.
                PostMessageW(self.hwnd as HWND, WM_CANCELMODE, 0, 0);
                PostMessageW(self.hwnd as HWND, STOP, 0, 0);
            }
        }
        // Give the owner time to delete the icon even on process exit, but
        // don't hang the editor if Explorer itself is unresponsive.
        let _ = self.done.recv_timeout(Duration::from_millis(500));
    }
}

struct Owner {
    icon: NOTIFYICONDATAW,
    taskbar_created: u32,
    tx: Sender<Action>,
    show_shortcut: Arc<Mutex<String>>,
    menu_open: Cell<bool>,
}

// One native owner per thread. Using shared references permits reentrancy
// during the menu's message pump without storing Rust pointers in HWNDs.
thread_local! {
    static OWNER: OnceCell<Owner> = const { OnceCell::new() };
}

fn format_tooltip(show_shortcut: &str) -> String {
    let tip = show_shortcut.trim();
    if tip.is_empty() {
        "FlashNote".to_owned()
    } else {
        format!("FlashNote ({tip})")
    }
}

fn write_tip(dest: &mut [u16; 128], text: &str) {
    dest.fill(0);
    for (out, ch) in dest.iter_mut().take(127).zip(text.encode_utf16()) {
        *out = ch;
    }
}

impl Owner {
    fn create(tx: Sender<Action>, show_shortcut: Arc<Mutex<String>>) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            if instance.is_null() || taskbar_created == 0 {
                return Err(io::Error::last_os_error().into());
            }
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: w!("FlashNote.TrayWindow"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                let err = io::Error::last_os_error();
                // Toggling the preference reuses this process-local class.
                if err.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS as i32) {
                    return Err(err.into());
                }
            }
            // Resource 1 is the multi-resolution icon in resources.rc. LR_SHARED
            // makes the module responsible for the icon handle's lifetime.
            let image = LoadImageW(
                instance,
                1usize as _,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            );
            if image.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.lpszClassName,
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let mut icon = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: ICON_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: CALLBACK,
                hIcon: image,
                ..Default::default()
            };
            let initial_tip = show_shortcut
                .lock()
                .map(|s| format_tooltip(&s))
                .unwrap_or_else(|_| "FlashNote".to_owned());
            write_tip(&mut icon.szTip, &initial_tip);
            icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let owner = Owner {
                icon,
                taskbar_created,
                tx,
                show_shortcut,
                menu_open: Cell::new(false),
            };
            let added = owner.add();
            if !added {
                DestroyWindow(hwnd);
            }
            ensure!(added, "{}", tr("无法创建托盘图标"));
            Ok(owner)
        }
    }

    fn add(&self) -> bool {
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &self.icon) == 0 {
                return false;
            }
            if Shell_NotifyIconW(NIM_SETVERSION, &self.icon) == 0 {
                Shell_NotifyIconW(NIM_DELETE, &self.icon);
                return false;
            }
        }
        true
    }

    fn on_event(&self, event: u32, anchor: WPARAM) {
        let action = match event {
            NIN_SELECT | NIN_KEYSELECT => Some(Action::Show),
            WM_CONTEXTMENU if !self.menu_open.replace(true) => {
                let shortcut = self
                    .show_shortcut
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                let action = menu(self.icon.hWnd, anchor, &shortcut);
                self.menu_open.set(false);
                if action.is_none() {
                    unsafe {
                        Shell_NotifyIconW(NIM_SETFOCUS, &self.icon);
                    }
                }
                action
            }
            _ => None,
        };
        if let Some(action) = action {
            let _ = self.tx.try_send(action);
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    OWNER.with(|cell| unsafe {
        let Some(owner) = cell.get().filter(|o| o.icon.hWnd == hwnd) else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            CALLBACK if (lp as u32 >> 16) == ICON_ID => owner.on_event(lp as u32 & 0xffff, wp),
            m if m == owner.taskbar_created => {
                // Return from the broadcast before calling back into Explorer.
                PostMessageW(hwnd, REFRESH, 0, 0);
            }
            REFRESH => {
                let mut icon = owner.icon;
                let tip = owner
                    .show_shortcut
                    .lock()
                    .map(|s| format_tooltip(&s))
                    .unwrap_or_else(|_| "FlashNote".to_owned());
                write_tip(&mut icon.szTip, &tip);
                if Shell_NotifyIconW(NIM_MODIFY, &icon) == 0 && !owner.add() {
                    PostMessageW(hwnd, STOP, 0, 0);
                }
            }
            STOP | WM_CLOSE => {
                if owner.menu_open.get() {
                    EndMenu();
                }
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    })
}

fn selection(id: i32) -> Option<Action> {
    let index = usize::try_from(id).ok()?.checked_sub(1)?;
    ITEMS.get(index).map(|item| item.0)
}

fn anchor_point(wp: WPARAM) -> POINT {
    // Signed screen coordinates also cover monitors left of or above primary.
    POINT {
        x: wp as i16 as i32,
        y: (wp >> 16) as i16 as i32,
    }
}

struct Popup(HMENU);

impl Drop for Popup {
    fn drop(&mut self) {
        // The menu is never attached to a window, so ownership stays here.
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

fn create_menu(show_shortcut: &str) -> Option<Popup> {
    unsafe {
        let handle = CreatePopupMenu();
        if handle.is_null() {
            return None;
        }
        let menu = Popup(handle);
        let tip = show_shortcut.trim();
        for (i, &(action, label)) in ITEMS.iter().enumerate() {
            if action == Action::Quit && AppendMenuW(handle, MF_SEPARATOR, 0, null()) == 0 {
                return None;
            }
            let text = if action == Action::Show && !tip.is_empty() {
                format!("{}\t{tip}", tr(label))
            } else {
                tr(label)
            };
            let wide: Vec<_> = text.encode_utf16().chain([0]).collect();
            if AppendMenuW(handle, MF_STRING, i + 1, wide.as_ptr()) == 0 {
                return None;
            }
        }
        SetMenuDefaultItem(handle, 1, 0);
        Some(menu)
    }
}

fn menu(hwnd: HWND, wp: WPARAM, show_shortcut: &str) -> Option<Action> {
    let Some(menu) = create_menu(show_shortcut) else {
        return Some(Action::Show);
    };
    unsafe {
        let mut pt = anchor_point(wp);
        if (pt.x == -1 && pt.y == -1) || wp == 0 {
            GetCursorPos(&mut pt);
        }
        // A foreground owner and a queued WM_NULL let a click outside dismiss
        // this menu reliably, including on consecutive right-clicks.
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenuEx(
            menu.0,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_WORKAREA,
            pt.x,
            pt.y,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        selection(id)
    }
}

fn native_window(window: &gpui_kit::Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

pub fn hide(window: &gpui_kit::Window) -> bool {
    let Some(hwnd) = native_window(window) else {
        return false;
    };
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
        IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) == 0
    }
}

#[cfg(not(test))]
pub fn restore(window: &gpui_kit::Window) -> bool {
    let Some(hwnd) = native_window(window) else {
        return false;
    };
    unsafe {
        // SW_SHOW preserves the current maximized placement. SW_RESTORE is
        // only necessary for a window that was actually minimized.
        ShowWindow(
            hwnd,
            if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(hwnd);
        IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_menu_has_localized_commands_and_quit_separator() {
        // Build the actual HMENU without opening it or registering an icon.
        let menu = create_menu("").expect("CreatePopupMenu");
        let handle = menu.0;
        unsafe {
            assert_eq!(GetMenuItemCount(handle), 6);
            assert_eq!(GetMenuDefaultItem(handle, 0, 0), 1);
            for (position, id) in [1, 2, 3, 4, 0, 5].into_iter().enumerate() {
                let mut item = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_FTYPE,
                    ..Default::default()
                };
                assert_ne!(GetMenuItemInfoW(handle, position as u32, 1, &mut item), 0);
                assert_eq!(item.fType & MFT_SEPARATOR != 0, id == 0);
                if id == 0 {
                    continue;
                }
                assert_eq!(GetMenuItemID(handle, position as i32), id);
                let mut label = [0u16; 128];
                let n = GetMenuStringW(
                    handle,
                    position as u32,
                    label.as_mut_ptr(),
                    label.len() as i32,
                    MF_BYPOSITION,
                );
                assert!(n > 0);
                assert_eq!(
                    String::from_utf16(&label[..n as usize]).unwrap(),
                    tr(ITEMS[id as usize - 1].1)
                );
            }
            drop(menu);
            assert_eq!(IsMenu(handle), 0);
        }
    }

    #[test]
    fn menu_commands_cannot_treat_cancel_as_quit() {
        assert_eq!(selection(0), None);
        assert_eq!(selection(-1), None);
        assert_eq!(selection(6), None);
        assert_eq!(selection(1), Some(Action::Show));
        assert_eq!(selection(2), Some(Action::New));
        assert_eq!(selection(3), Some(Action::Library));
        assert_eq!(selection(4), Some(Action::Open));
        assert_eq!(selection(5), Some(Action::Quit));
    }

    #[test]
    fn menu_anchor_preserves_negative_monitor_coordinates() {
        let point = anchor_point(((-720i16 as u16 as usize) << 16) | (-120i16 as u16 as usize));
        assert_eq!((point.x, point.y), (-120, -720));
    }

    #[test]
    fn menu_and_tooltip_include_show_shortcut_when_configured() {
        assert_eq!(format_tooltip(""), "FlashNote");
        assert_eq!(format_tooltip("Ctrl+Alt+F"), "FlashNote (Ctrl+Alt+F)");
        let menu = create_menu("Ctrl+Alt+F").expect("CreatePopupMenu");
        let mut label = [0u16; 128];
        let n = unsafe {
            GetMenuStringW(
                menu.0,
                0,
                label.as_mut_ptr(),
                label.len() as i32,
                MF_BYPOSITION,
            )
        };
        assert!(n > 0);
        let text = String::from_utf16(&label[..n as usize]).unwrap();
        assert_eq!(text, format!("{}\tCtrl+Alt+F", tr(ITEMS[0].1)));
    }
}
