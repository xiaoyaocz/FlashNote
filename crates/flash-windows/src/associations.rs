//! Safe file type associations.
//! - MSIX installs declare all built-in formats in Store.appxmanifest (read-only inside the app).
//! - Portable runs never touch the registry unless the user explicitly applies selected formats,
//!   and never modify Windows' protected UserChoice default.
use super::{EXE, hkcu, packages, shell_changed};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW},
    core::{HSTRING, PCWSTR, PWSTR},
};
use winreg::{RegKey, RegValue, enums::*};

const LEGACY: &str = "FlashNote.Text";
const CAPABILITIES: &str = r"Software\FlashNote\Capabilities";
const REGISTERED: &str = r"Software\RegisteredApplications";
const DEFAULT_CUSTOM_ICON: u16 = 101;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FormatGroup {
    Text,
    Markdown,
    ConfigData,
    Code,
    Custom,
}

#[derive(Clone, Copy, Debug)]
pub struct FormatSpec {
    pub extension: &'static str,
    pub group: FormatGroup,
    pub icon_id: u16,
}

/// Single source of truth synced 1:1 with `packaging/Store.appxmanifest`.
/// Deliberately excludes executable/script/system types (.bat, .cmd, .reg, .exe, .vbs, etc.).
pub const FORMAT_CATALOG: &[FormatSpec] = &[
    // Text
    FormatSpec { extension: ".txt", group: FormatGroup::Text, icon_id: 101 },
    FormatSpec { extension: ".text", group: FormatGroup::Text, icon_id: 102 },
    FormatSpec { extension: ".log", group: FormatGroup::Text, icon_id: 103 },
    // Markdown
    FormatSpec { extension: ".md", group: FormatGroup::Markdown, icon_id: 107 },
    FormatSpec { extension: ".markdown", group: FormatGroup::Markdown, icon_id: 108 },
    // Config & Data
    FormatSpec { extension: ".json", group: FormatGroup::ConfigData, icon_id: 109 },
    FormatSpec { extension: ".yaml", group: FormatGroup::ConfigData, icon_id: 111 },
    FormatSpec { extension: ".yml", group: FormatGroup::ConfigData, icon_id: 112 },
    FormatSpec { extension: ".toml", group: FormatGroup::ConfigData, icon_id: 113 },
    FormatSpec { extension: ".ini", group: FormatGroup::ConfigData, icon_id: 104 },
    FormatSpec { extension: ".cfg", group: FormatGroup::ConfigData, icon_id: 105 },
    FormatSpec { extension: ".conf", group: FormatGroup::ConfigData, icon_id: 106 },
    FormatSpec { extension: ".xml", group: FormatGroup::ConfigData, icon_id: 110 },
    FormatSpec { extension: ".csv", group: FormatGroup::ConfigData, icon_id: 114 },
    FormatSpec { extension: ".tsv", group: FormatGroup::ConfigData, icon_id: 115 },
    // Code & Web
    FormatSpec { extension: ".svg", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".html", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".htm", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".css", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".js", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".jsx", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".ts", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".tsx", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".rs", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".py", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".go", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".c", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".cpp", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".h", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".hpp", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".java", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".cs", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".lua", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".php", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".dart", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".sql", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".sh", group: FormatGroup::Code, icon_id: 116 },
    FormatSpec { extension: ".ps1", group: FormatGroup::Code, icon_id: 116 },
];

const BLOCKED_EXTENSIONS: &[&str] = &[
    ".exe",
    ".bat",
    ".cmd",
    ".com",
    ".msi",
    ".msp",
    ".msix",
    ".msixbundle",
    ".appx",
    ".appxbundle",
    ".scr",
    ".pif",
    ".reg",
    ".vbs",
    ".vbe",
    ".wsf",
    ".wsh",
    ".hta",
    ".lnk",
    ".url",
    ".cpl",
    ".dll",
    ".sys",
    ".drv",
    ".ocx",
    ".msc",
    ".inf",
    ".jar",
    ".jse",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatAssociation {
    pub extension: String,
    pub group: FormatGroup,
    pub registered: bool,
    pub is_default: bool,
    pub current_app: String,
}

pub fn validate_custom_extension(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("请输入要添加的文件扩展名，例如 .log2".into());
    }
    let normalized = if trimmed.starts_with('.') {
        trimmed
    } else {
        format!(".{trimmed}")
    };
    let rest = &normalized[1..];
    if normalized.len() < 2 || normalized.len() > 24 {
        return Err("扩展名长度需在 1 到 23 个字符之间。".into());
    }
    let mut chars = rest.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err("扩展名仅支持英文字母、数字、下划线或连字符，且须以字母或数字开头。".into());
    }
    if BLOCKED_EXTENSIONS.contains(&normalized.as_str()) {
        return Err("出于安全考虑，不允许关联可执行、脚本或系统扩展名。".into());
    }
    Ok(normalized)
}

fn progid_for(ext: &str) -> String {
    format!("FlashNote.File{ext}")
}

fn icon_for(ext: &str) -> u16 {
    FORMAT_CATALOG
        .iter()
        .find(|spec| spec.extension == ext)
        .map(|spec| spec.icon_id)
        .unwrap_or(DEFAULT_CUSTOM_ICON)
}

fn class_key(progid: &str) -> String {
    format!(r"Software\Classes\{progid}")
}

fn open_with_key(ext: &str) -> String {
    format!(r"Software\Classes\{ext}\OpenWithProgids")
}

fn open_command(root: &Path) -> String {
    format!(r#""{}" -- "%1""#, root.join(EXE).display())
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

#[derive(PartialEq, Eq)]
enum Owner {
    Missing,
    Ours,
    Other(String),
}

fn owner(hive: &RegKey, key: &str, root: &Path) -> io::Result<Owner> {
    let Some(k) = optional(hive.open_subkey(key))? else {
        return Ok(Owner::Missing);
    };
    Ok(match k.get_value::<OsString, _>("FlashNoteOwner") {
        Ok(s) if Path::new(&s) == root => Owner::Ours,
        Ok(s) => Owner::Other(s.to_string_lossy().into_owned()),
        Err(_) => Owner::Other(String::new()),
    })
}

pub(crate) fn registered_portable_extensions(
    hive: &RegKey,
    root: &Path,
) -> io::Result<(BTreeSet<String>, Option<String>)> {
    match owner(hive, CAPABILITIES, root)? {
        Owner::Missing => return Ok((BTreeSet::new(), None)),
        Owner::Other(other) => return Ok((BTreeSet::new(), Some(other))),
        Owner::Ours => {}
    }
    let mut result = BTreeSet::new();
    if let Some(files) = optional(hive.open_subkey(format!(r"{CAPABILITIES}\FileAssociations")))? {
        for (name, _) in files.enum_values().flatten() {
            let lower = name.to_ascii_lowercase();
            if lower.starts_with('.') {
                result.insert(lower);
            }
        }
    }
    Ok((result, None))
}

pub(crate) fn has_portable_registration(hive: &RegKey, root: &Path) -> bool {
    registered_portable_extensions(hive, root).is_ok_and(|(set, _)| !set.is_empty())
}

fn remove_choice(hive: &RegKey, ext: &str, progid: &str) -> io::Result<()> {
    optional(
        hive.open_subkey_with_flags(open_with_key(ext), KEY_SET_VALUE)
            .and_then(|key| key.delete_value(progid)),
    )?;
    Ok(())
}

fn apply_portable_hive(
    hive: &RegKey,
    root: &Path,
    extensions: &[String],
) -> Result<(), String> {
    let mut desired = BTreeSet::new();
    for raw in extensions {
        desired.insert(validate_custom_extension(raw)?);
    }
    if desired.is_empty() {
        return clear_portable_hive(hive, root).map_err(|e| e.to_string());
    }

    // Check ownership of Capabilities, RegisteredApplications, and all targets before mutating.
    if let Owner::Other(other) = owner(hive, CAPABILITIES, root).map_err(|e| e.to_string())? {
        return Err(format_conflict(&other));
    }
    if let Some(apps) = optional(hive.open_subkey(REGISTERED)).map_err(|e| e.to_string())?
        && optional(apps.get_value::<String, _>("FlashNote"))
            .map_err(|e| e.to_string())?
            .is_some_and(|s| s != CAPABILITIES)
    {
        return Err("其他应用已注册 FlashNote 名称。".into());
    }
    for ext in &desired {
        let progid = progid_for(ext);
        if let Owner::Other(other) =
            owner(hive, &class_key(&progid), root).map_err(|e| e.to_string())?
        {
            return Err(format_conflict(&other));
        }
    }

    let (previous, _) = registered_portable_extensions(hive, root).map_err(|e| e.to_string())?;
    let exe = root.join(EXE);
    let command = open_command(root);
    let legacy = owner(hive, &class_key(LEGACY), root).map_err(|e| e.to_string())? == Owner::Ours;

    let (app, _) = hive.create_subkey(CAPABILITIES).map_err(|e| e.to_string())?;
    app.set_value("FlashNoteOwner", &root.as_os_str())
        .and_then(|_| app.set_value("ApplicationName", &"FlashNote"))
        .and_then(|_| app.set_value("ApplicationIcon", &format!(r#""{}",0"#, exe.display())))
        .and_then(|_| app.set_value("ApplicationDescription", &"速记、Markdown 和多标签文本编辑"))
        .map_err(|e| e.to_string())?;
    let (files, _) = app
        .create_subkey("FileAssociations")
        .map_err(|e| e.to_string())?;

    // Remove previously owned extensions that are no longer selected.
    for old_ext in previous.difference(&desired) {
        let progid = progid_for(old_ext);
        if owner(hive, &class_key(&progid), root).map_err(|e| e.to_string())? == Owner::Ours {
            remove_choice(hive, old_ext, &progid).map_err(|e| e.to_string())?;
            hive.delete_subkey_all(class_key(&progid))
                .map_err(|e| e.to_string())?;
        }
        optional(files.delete_value(old_ext)).map_err(|e| e.to_string())?;
    }

    for ext in &desired {
        let progid = progid_for(ext);
        let icon_id = icon_for(ext);
        let (kind, _) = hive
            .create_subkey(class_key(&progid))
            .map_err(|e| e.to_string())?;
        kind.set_value("FlashNoteOwner", &root.as_os_str())
            .and_then(|_| {
                kind.set_value(
                    "",
                    &format!("FlashNote {} 文档", ext[1..].to_ascii_uppercase()),
                )
            })
            .and_then(|_| {
                kind.create_subkey("DefaultIcon")?
                    .0
                    .set_value("", &format!(r#""{}",-{icon_id}"#, exe.display()))
            })
            .and_then(|_| {
                kind.create_subkey(r"shell\open\command")?
                    .0
                    .set_value("", &command)
            })
            .map_err(|e| e.to_string())?;
        files.set_value(ext, &progid).map_err(|e| e.to_string())?;
        let (choices, _) = hive
            .create_subkey(open_with_key(ext))
            .map_err(|e| e.to_string())?;
        choices
            .set_raw_value(
                &progid,
                &RegValue {
                    vtype: REG_NONE,
                    bytes: Vec::new(),
                },
            )
            .map_err(|e| e.to_string())?;
        if legacy {
            optional(choices.delete_value(LEGACY)).map_err(|e| e.to_string())?;
        }
    }

    let (applications, _) = hive.create_subkey(REGISTERED).map_err(|e| e.to_string())?;
    applications
        .set_value("FlashNote", &CAPABILITIES)
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn clear_portable_hive(hive: &RegKey, root: &Path) -> io::Result<()> {
    let mut to_remove: BTreeSet<String> = FORMAT_CATALOG
        .iter()
        .map(|s| s.extension.to_owned())
        .collect();
    if owner(hive, CAPABILITIES, root)? == Owner::Ours {
        let (registered, _) = registered_portable_extensions(hive, root)?;
        to_remove.extend(registered);
        if let Some(apps) = optional(hive.open_subkey_with_flags(REGISTERED, KEY_READ | KEY_SET_VALUE))?
            && apps
                .get_value::<String, _>("FlashNote")
                .is_ok_and(|s| s == CAPABILITIES)
        {
            apps.delete_value("FlashNote")?;
        }
        hive.delete_subkey_all(CAPABILITIES)?;
    }
    for ext in &to_remove {
        let progid = progid_for(ext);
        let key = class_key(&progid);
        if owner(hive, &key, root)? == Owner::Ours {
            remove_choice(hive, ext, &progid)?;
            hive.delete_subkey_all(key)?;
        }
    }
    if owner(hive, &class_key(LEGACY), root)? == Owner::Ours {
        for ext in &to_remove {
            remove_choice(hive, ext, LEGACY)?;
        }
        hive.delete_subkey_all(class_key(LEGACY))?;
    }
    Ok(())
}

fn format_conflict(other: &str) -> String {
    if other.is_empty() {
        "发现其他应用创建的文件关联，未覆盖。".into()
    } else {
        format!("当前电脑已有另一路径的 FlashNote 注册了文件关联（{other}），请先在原位置清除后再操作。")
    }
}

fn current_exe_dir() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(Path::to_owned)
        .ok_or_else(|| "无法读取程序所在目录".into())
}

pub(crate) fn apply_portable_associations(extensions: &[String]) -> Result<(), String> {
    let root = current_exe_dir()?;
    apply_portable_hive(&hkcu(), &root, extensions)?;
    shell_changed();
    Ok(())
}

pub(crate) fn clear_portable_associations() -> Result<(), String> {
    let root = current_exe_dir()?;
    clear_portable_hive(&hkcu(), &root).map_err(|e| e.to_string())?;
    shell_changed();
    Ok(())
}

fn query_association(extension: &str, field: ASSOCSTR) -> Option<OsString> {
    let name = HSTRING::from(extension);
    let mut len = if field == ASSOCSTR_EXECUTABLE {
        32768
    } else {
        1024
    };
    let mut buf = vec![0u16; len as usize];
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            field,
            &name,
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if hr.is_err() || len <= 1 || len as usize > buf.len() {
        return None;
    }
    Some(OsString::from_wide(&buf[..len as usize - 1]))
}

fn matches_current_app(packaged: bool, current_exe: Option<&Path>, target: &Path) -> bool {
    let Some(exe) = current_exe else {
        return false;
    };
    let eq = |a: &Path, b: &Path| {
        a.to_string_lossy()
            .replace('/', "\\")
            .eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
    };
    if eq(exe, target) {
        return true;
    }
    if packaged {
        return target
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(EXE))
            && target
                .parent()
                .zip(exe.parent())
                .is_some_and(|(a, b)| eq(a, b));
    }
    false
}

pub(crate) fn query_associations(
    packaged: bool,
    current_exe: Option<&Path>,
    hive: &RegKey,
) -> (Vec<FormatAssociation>, Option<String>) {
    let _apartment = packages::Apartment::open().ok();
    let (registered_set, conflict) = if packaged {
        (
            FORMAT_CATALOG
                .iter()
                .map(|s| s.extension.to_owned())
                .collect::<BTreeSet<_>>(),
            None,
        )
    } else if let Some(root) = current_exe.and_then(Path::parent) {
        registered_portable_extensions(hive, root).unwrap_or_default()
    } else {
        (BTreeSet::new(), None)
    };

    let mut formats = Vec::with_capacity(FORMAT_CATALOG.len() + 8);
    let mut seen = BTreeSet::new();
    for spec in FORMAT_CATALOG {
        seen.insert(spec.extension);
        let assoc_exe = query_association(spec.extension, ASSOCSTR_EXECUTABLE).map(PathBuf::from);
        let is_default = assoc_exe
            .as_deref()
            .is_some_and(|target| matches_current_app(packaged, current_exe, target));
        let current_app = query_association(spec.extension, ASSOCSTR_FRIENDLYAPPNAME)
            .or_else(|| assoc_exe.as_deref()?.file_name().map(OsStr::to_owned))
            .map(|name| {
                name.to_string_lossy()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "未指定".to_owned());
        formats.push(FormatAssociation {
            extension: spec.extension.to_owned(),
            group: spec.group,
            registered: packaged || registered_set.contains(spec.extension),
            is_default,
            current_app,
        });
    }

    if !packaged {
        for ext in &registered_set {
            if seen.contains(ext.as_str()) {
                continue;
            }
            let assoc_exe = query_association(ext, ASSOCSTR_EXECUTABLE).map(PathBuf::from);
            let is_default = assoc_exe
                .as_deref()
                .is_some_and(|target| matches_current_app(false, current_exe, target));
            let current_app = query_association(ext, ASSOCSTR_FRIENDLYAPPNAME)
                .or_else(|| assoc_exe.as_deref()?.file_name().map(OsStr::to_owned))
                .map(|name| {
                    name.to_string_lossy()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "未指定".to_owned());
            formats.push(FormatAssociation {
                extension: ext.clone(),
                group: FormatGroup::Custom,
                registered: true,
                is_default,
                current_app,
            });
        }
    }

    (formats, conflict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const ROOT: &str = r"C:\便携 & Test\FlashNote";

    #[test]
    fn store_manifest_matches_format_catalog() {
        let manifest = include_str!("../../../packaging/Store.appxmanifest");
        let re = regex::Regex::new(r"<uap:FileType>([^<]+)</uap:FileType>").unwrap();
        let manifest_exts: BTreeSet<String> = re
            .captures_iter(manifest)
            .map(|cap| cap[1].trim().to_ascii_lowercase())
            .collect();
        let catalog_exts: BTreeSet<String> = FORMAT_CATALOG
            .iter()
            .map(|spec| spec.extension.to_owned())
            .collect();
        assert_eq!(manifest_exts, catalog_exts);
        assert_eq!(catalog_exts.len(), 38);
    }

    #[test]
    fn builtin_icons_exist_in_resources_rc() {
        let rc = include_str!("../../../resources.rc");
        let ids: HashSet<u16> = FORMAT_CATALOG.iter().map(|s| s.icon_id).collect();
        for id in ids {
            let prefix = format!("{id} ICON ");
            assert!(
                rc.lines().any(|line| line.trim().starts_with(&prefix)),
                "missing resource icon id {id}"
            );
        }
    }

    #[test]
    fn custom_extension_validation_blocks_dangerous_types() {
        assert_eq!(validate_custom_extension("LOG2").unwrap(), ".log2");
        assert_eq!(validate_custom_extension(" .my-cfg_1 ").unwrap(), ".my-cfg_1");
        assert!(validate_custom_extension("").is_err());
        assert!(validate_custom_extension(".").is_err());
        assert!(validate_custom_extension(".-bad").is_err());
        assert!(validate_custom_extension(".a b").is_err());
        for bad in [".exe", ".bat", ".cmd", ".reg", ".vbs", ".ps", ".msi", ".msix", ".dll"] {
            if bad == ".ps" {
                assert!(validate_custom_extension(bad).is_ok());
            } else {
                assert!(validate_custom_extension(bad).is_err(), "{bad} should be blocked");
            }
        }
    }

    #[test]
    fn portable_selective_register_update_custom_and_clear() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let hive = RegKey::load_app_key(dir.path().join("assoc.dat"), true)?;
        let root = Path::new(ROOT);

        // Initial register: subset + custom.
        let initial = vec![".txt".to_owned(), ".md".to_owned(), ".log2".to_owned()];
        apply_portable_hive(&hive, root, &initial).unwrap();
        let (reg, conflict) = registered_portable_extensions(&hive, root)?;
        assert!(conflict.is_none());
        assert_eq!(
            reg,
            [".log2", ".md", ".txt"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        assert_eq!(
            hive.open_subkey(open_with_key(".log2"))?
                .get_raw_value("FlashNote.File.log2")?
                .vtype,
            REG_NONE
        );

        // Update: remove .md and .log2, add .csv.
        let updated = vec![".txt".to_owned(), ".csv".to_owned()];
        apply_portable_hive(&hive, root, &updated).unwrap();
        assert!(hive.open_subkey(class_key("FlashNote.File.md")).is_err());
        assert!(
            hive.open_subkey(open_with_key(".md"))?
                .get_raw_value("FlashNote.File.md")
                .is_err()
        );
        assert!(hive.open_subkey(class_key("FlashNote.File.log2")).is_err());
        let csv_icon: String = hive
            .open_subkey(class_key("FlashNote.File.csv"))?
            .open_subkey("DefaultIcon")?
            .get_value("")?;
        assert!(csv_icon.ends_with(",-114"), "{csv_icon}");

        // Clear removes everything owned by this root.
        clear_portable_hive(&hive, root)?;
        assert!(hive.open_subkey(CAPABILITIES).is_err());
        assert!(hive.open_subkey(class_key("FlashNote.File.txt")).is_err());
        assert!(hive.open_subkey(class_key("FlashNote.File.csv")).is_err());
        assert!(
            hive.open_subkey(REGISTERED)?
                .get_raw_value("FlashNote")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn foreign_owner_blocks_overwrite_and_preserves_foreign_keys() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let hive = RegKey::load_app_key(dir.path().join("foreign.dat"), true)?;
        let root = Path::new(ROOT);
        let foreign = "FlashNote.File.toml";
        let key = hive.create_subkey(class_key(foreign))?.0;
        key.set_value("FlashNoteOwner", &r"C:\Other")?;
        let choices = hive.create_subkey(open_with_key(".toml"))?.0;
        choices.set_value(foreign, &"other")?;

        assert!(apply_portable_hive(&hive, root, &[".toml".to_owned(), ".txt".to_owned()]).is_err());
        assert!(hive.open_subkey(CAPABILITIES).is_err());
        assert!(hive.open_subkey(class_key("FlashNote.File.txt")).is_err());

        clear_portable_hive(&hive, root)?;
        assert_eq!(key.get_value::<String, _>("FlashNoteOwner")?, r"C:\Other");
        assert_eq!(choices.get_value::<String, _>(foreign)?, "other");
        Ok(())
    }
}
