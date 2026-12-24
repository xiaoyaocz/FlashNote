//! Silent auto-start management for MSIX (StartupTask) and Portable (HKCU Run).
use super::{hkcu, is_packaged, packages, shell_open};
use std::{io, path::Path};
use windows::{
    ApplicationModel::{StartupTask, StartupTaskState},
    core::HSTRING,
};
use winreg::{RegKey, enums::*};

pub const STARTUP_TASK_ID: &str = "FlashNoteStartup";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const RUN_VALUE: &str = "FlashNote";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupState {
    Enabled,
    EnabledByPolicy,
    Disabled,
    DisabledByUser,
    DisabledByPolicy,
    /// Portable Run key exists but points to a different executable path.
    OtherPath(String),
}

impl StartupState {
    pub fn is_enabled(&self) -> bool {
        matches!(self, Self::Enabled | Self::EnabledByPolicy)
    }
}

fn format_run_command(exe: &Path) -> String {
    format!(r#""{}" --silent"#, exe.display())
}

fn extract_executable(command: &str) -> &str {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return &rest[..end];
        }
        return rest;
    }
    trimmed.split_whitespace().next().unwrap_or("")
}

fn same_path(a: &str, b: &Path) -> bool {
    let norm = |s: &str| s.replace('/', "\\").to_ascii_lowercase();
    norm(a) == norm(&b.to_string_lossy())
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn is_approved_disabled(hive: &RegKey) -> io::Result<bool> {
    let Some(approved) = optional(hive.open_subkey(APPROVED_KEY))? else {
        return Ok(false);
    };
    let Some(raw) = optional(approved.get_raw_value(RUN_VALUE))? else {
        return Ok(false);
    };
    Ok(raw.bytes.first().is_some_and(|&b| b & 1 == 1))
}

fn query_portable(hive: &RegKey, exe: &Path) -> io::Result<StartupState> {
    let Some(run) = optional(hive.open_subkey(RUN_KEY))? else {
        return Ok(StartupState::Disabled);
    };
    let Some(command) = optional(run.get_value::<String, _>(RUN_VALUE))? else {
        return Ok(StartupState::Disabled);
    };
    let target = extract_executable(&command);
    if target.is_empty() {
        return Ok(StartupState::Disabled);
    }
    if !same_path(target, exe) {
        return Ok(StartupState::OtherPath(target.to_owned()));
    }
    if is_approved_disabled(hive)? {
        Ok(StartupState::DisabledByUser)
    } else {
        Ok(StartupState::Enabled)
    }
}

fn set_portable(hive: &RegKey, exe: &Path, enabled: bool) -> io::Result<StartupState> {
    if enabled {
        let (run, _) = hive.create_subkey(RUN_KEY)?;
        run.set_value(RUN_VALUE, &format_run_command(exe))?;
        query_portable(hive, exe)
    } else {
        clear_portable_startup(hive, exe)?;
        query_portable(hive, exe)
    }
}

fn clear_portable_startup(hive: &RegKey, exe: &Path) -> io::Result<()> {
    let Some(run) = optional(hive.open_subkey_with_flags(RUN_KEY, KEY_READ | KEY_SET_VALUE))? else {
        return Ok(());
    };
    let Some(command) = optional(run.get_value::<String, _>(RUN_VALUE))? else {
        return Ok(());
    };
    let target = extract_executable(&command);
    if !target.is_empty() && same_path(target, exe) {
        optional(run.delete_value(RUN_VALUE))?;
    }
    Ok(())
}

fn map_task_state(state: StartupTaskState) -> StartupState {
    match state {
        StartupTaskState::Enabled => StartupState::Enabled,
        StartupTaskState::EnabledByPolicy => StartupState::EnabledByPolicy,
        StartupTaskState::Disabled => StartupState::Disabled,
        StartupTaskState::DisabledByUser => StartupState::DisabledByUser,
        StartupTaskState::DisabledByPolicy => StartupState::DisabledByPolicy,
        _ => StartupState::Disabled,
    }
}

fn query_packaged() -> Result<StartupState, String> {
    let _apartment = packages::Apartment::open()?;
    let task = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID))
        .and_then(|op| op.join())
        .map_err(|e| format!("无法查询开机启动状态：{e}"))?;
    let state = task.State().map_err(|e| e.to_string())?;
    Ok(map_task_state(state))
}

fn set_packaged(enabled: bool) -> Result<StartupState, String> {
    let _apartment = packages::Apartment::open()?;
    let task = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID))
        .and_then(|op| op.join())
        .map_err(|e| format!("无法获取开机启动任务：{e}"))?;
    if enabled {
        let current = task.State().map_err(|e| e.to_string())?;
        if current == StartupTaskState::Disabled {
            let next = task
                .RequestEnableAsync()
                .and_then(|op| op.join())
                .map_err(|e| format!("无法启用开机静默启动：{e}"))?;
            return Ok(map_task_state(next));
        }
        return Ok(map_task_state(current));
    }
    task.Disable()
        .map_err(|e| format!("无法关闭开机静默启动：{e}"))?;
    let next = task.State().map_err(|e| e.to_string())?;
    Ok(map_task_state(next))
}

pub fn startup_status() -> Result<StartupState, String> {
    if is_packaged() {
        query_packaged()
    } else {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        query_portable(&hkcu(), &exe).map_err(|e| e.to_string())
    }
}

pub fn set_startup(enabled: bool) -> Result<StartupState, String> {
    if is_packaged() {
        set_packaged(enabled)
    } else {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        set_portable(&hkcu(), &exe, enabled).map_err(|e| e.to_string())
    }
}

pub fn open_startup_settings() -> Result<(), String> {
    shell_open("ms-settings:startupapps")
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::RegValue;

    #[test]
    fn portable_startup_respects_enabled_disabled_approved_and_foreign_paths() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let hive = RegKey::load_app_key(dir.path().join("startup.dat"), true)?;
        let exe = Path::new(r"C:\便携 工具\FlashNote.exe");
        let other = Path::new(r"D:\Other\FlashNote.exe");

        assert_eq!(query_portable(&hive, exe)?, StartupState::Disabled);

        assert_eq!(set_portable(&hive, exe, true)?, StartupState::Enabled);
        let written: String = hive.open_subkey(RUN_KEY)?.get_value(RUN_VALUE)?;
        assert_eq!(written, r#""C:\便携 工具\FlashNote.exe" --silent"#);

        // Task Manager disables entry via odd first byte in StartupApproved\Run.
        let (approved, _) = hive.create_subkey(APPROVED_KEY)?;
        approved.set_raw_value(
            RUN_VALUE,
            &RegValue {
                vtype: REG_BINARY,
                bytes: vec![0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            },
        )?;
        assert_eq!(query_portable(&hive, exe)?, StartupState::DisabledByUser);
        // Re-enabling from the app must NOT override the Task Manager lock.
        assert_eq!(set_portable(&hive, exe, true)?, StartupState::DisabledByUser);

        // Even first byte means enabled.
        approved.set_raw_value(
            RUN_VALUE,
            &RegValue {
                vtype: REG_BINARY,
                bytes: vec![0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            },
        )?;
        assert_eq!(query_portable(&hive, exe)?, StartupState::Enabled);

        // Another copy sees OtherPath and must not delete our Run entry.
        assert_eq!(
            query_portable(&hive, other)?,
            StartupState::OtherPath(exe.to_string_lossy().into_owned())
        );
        clear_portable_startup(&hive, other)?;
        assert_eq!(query_portable(&hive, exe)?, StartupState::Enabled);

        // Disabling from the owning copy deletes the Run value cleanly.
        assert_eq!(set_portable(&hive, exe, false)?, StartupState::Disabled);
        assert!(
            optional(hive.open_subkey(RUN_KEY)?.get_value::<String, _>(RUN_VALUE))?.is_none()
        );
        Ok(())
    }

    #[test]
    fn extract_executable_handles_quoted_and_unquoted_commands() {
        assert_eq!(
            extract_executable(r#""C:\Program Files\FlashNote\FlashNote.exe" --silent"#),
            r"C:\Program Files\FlashNote\FlashNote.exe"
        );
        assert_eq!(
            extract_executable(r"C:\Tools\FlashNote.exe --silent"),
            r"C:\Tools\FlashNote.exe"
        );
    }
}
