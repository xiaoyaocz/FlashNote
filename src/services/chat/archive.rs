//! One local, current-user DPAPI blob per document and model. Never persist
//! attachments, credentials, reasoning, tools or incomplete answers.
use super::{HISTORY_BYTES, HISTORY_TURNS};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    ptr, slice,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

const VERSION: u8 = 2;
const MAX_SESSIONS: usize = 6;
// JSON can expand an ASCII control byte to six bytes. Leave room for IDs,
// structure and DPAPI overhead, while bounding reads before allocating.
const MAX_FILE: usize = 5 * 1024 * 1024;
const MAX_STEPS_PER_TURN: usize = 32;
const MAX_STEP_SUMMARY: usize = 256;

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredStep {
    pub name: String,
    pub summary: String,
    pub ok: bool,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredTurn {
    pub user: String,
    pub assistant: String,
    #[serde(default)]
    pub steps: Vec<StoredStep>,
    #[serde(default)]
    pub changeset_summary: Option<String>,
}

impl StoredTurn {
    pub(super) fn bytes(&self) -> usize {
        self.user.len()
            + self.assistant.len()
            + self
                .steps
                .iter()
                .map(|s| s.name.len() + s.summary.len())
                .sum::<usize>()
            + self.changeset_summary.as_ref().map_or(0, String::len)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    pub active: String,
    /// Most recently used first. Preserve caller order on disk.
    pub sessions: Vec<Session>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub id: String,
    pub turns: Vec<StoredTurn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyArchive {
    active: String,
    sessions: Vec<LegacySession>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySession {
    id: String,
    turns: Vec<(String, String)>,
}

impl From<LegacyArchive> for Archive {
    fn from(legacy: LegacyArchive) -> Self {
        Self {
            active: legacy.active,
            sessions: legacy
                .sessions
                .into_iter()
                .map(|s| Session {
                    id: s.id,
                    turns: s
                        .turns
                        .into_iter()
                        .map(|(user, assistant)| StoredTurn {
                            user,
                            assistant,
                            steps: Vec::new(),
                            changeset_summary: None,
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

impl Archive {
    fn validate(&self) -> Result<()> {
        ensure!(self.sessions.len() <= MAX_SESSIONS, "AI 会话数超出限制");
        ensure!(
            self.active.is_empty() || self.sessions.iter().any(|s| s.id == self.active),
            "AI 会话不存在"
        );
        for (i, s) in self.sessions.iter().enumerate() {
            ensure!(
                !s.id.is_empty()
                    && s.id.len() <= 256
                    && !self.sessions[..i].iter().any(|v| v.id == s.id),
                "AI 会话标识无效"
            );
            ensure!(
                s.turns.len() <= HISTORY_TURNS
                    && s.turns.iter().map(StoredTurn::bytes).sum::<usize>() <= HISTORY_BYTES,
                "AI 对话超出限制"
            );
            for t in &s.turns {
                ensure!(t.steps.len() <= MAX_STEPS_PER_TURN, "AI 步骤记录超出限制");
                for step in &t.steps {
                    ensure!(step.summary.len() <= MAX_STEP_SUMMARY, "AI 步骤摘要过长");
                }
            }
        }
        Ok(())
    }
}

struct ArchiveFile {
    path: PathBuf,
    entropy: [u8; 32],
}

impl ArchiveFile {
    fn new(dir: &Path, scope: &str) -> Self {
        let hash = Sha256::digest(scope.as_bytes());
        Self {
            path: dir.join("chat").join(format!("{hash:x}.bin")),
            // A blob copied to another document's filename must not decrypt.
            entropy: hash.into(),
        }
    }

    fn read(&self) -> Result<Option<Archive>> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let len = file.metadata()?.len();
        ensure!((1..=MAX_FILE as u64).contains(&len), "AI 对话文件大小异常");
        let mut encrypted = Vec::with_capacity(len as usize + 1);
        file.take(len + 1).read_to_end(&mut encrypted)?;
        ensure!(encrypted.len() == len as usize, "AI 对话文件已变化");
        let mut plain = self
            .crypt(&mut encrypted, false)
            .context("无法解密本机 AI 对话")?;
        let (version, payload): (u8, serde_json::Value) = serde_json::from_slice(plain.bytes())
            .map_err(|_| anyhow::anyhow!("AI 对话文件格式异常"))?;
        let archive: Archive = match version {
            1 => {
                let legacy: LegacyArchive = serde_json::from_value(payload)
                    .map_err(|_| anyhow::anyhow!("AI 对话文件格式异常"))?;
                legacy.into()
            }
            VERSION => serde_json::from_value(payload)
                .map_err(|_| anyhow::anyhow!("AI 对话文件格式异常"))?,
            _ => anyhow::bail!("不支持此版本的 AI 对话文件"),
        };
        archive.validate()?;
        Ok(Some(archive))
    }

    fn crypt(&self, input: &mut [u8], protect: bool) -> Result<LocalBlob> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: input.len().try_into()?,
            pbData: input.as_mut_ptr(),
        };
        let mut entropy = self.entropy;
        let entropy = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: Both input buffers remain alive during these synchronous
        // calls. The output belongs to LocalFree. No machine-wide flag or UI.
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &input,
                    ptr::null(),
                    &entropy,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    ptr::null_mut(),
                    &entropy,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let out = LocalBlob(out);
        ensure!(
            !out.0.pbData.is_null() && (1..=MAX_FILE).contains(&(out.0.cbData as usize)),
            "AI 对话文件大小异常"
        );
        Ok(out)
    }
}

struct LocalBlob(CRYPT_INTEGER_BLOB);

impl LocalBlob {
    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: A successful DPAPI call returns an owned, non-null buffer.
        unsafe { slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize) }
    }
}

impl Drop for LocalBlob {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            wipe(self.bytes());
            // SAFETY: This wrapper uniquely owns the DPAPI allocation.
            unsafe { LocalFree(self.0.pbData.cast()) };
        }
    }
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: The mutable slice is exclusively owned until deallocation.
        unsafe { ptr::write_volatile(byte, 0) }
    }
}

pub(super) fn load(dir: &Path, scope: &str) -> Result<Archive> {
    Ok(ArchiveFile::new(dir, scope).read()?.unwrap_or_default())
}

pub(super) fn save(dir: &Path, scope: &str, archive: &Archive) -> Result<()> {
    archive.validate()?;
    let file = ArchiveFile::new(dir, scope);
    // A portable copy can belong to another Windows account. Even if a
    // caller falls back to an empty conversation, do not overwrite that copy.
    let existed = file.read()?.is_some();
    if archive.sessions.is_empty() {
        if existed {
            fs::remove_file(&file.path)?;
        }
        return Ok(());
    }
    let mut plain = serde_json::to_vec(&(VERSION, archive))?;
    let protected = file.crypt(&mut plain, true);
    wipe(&mut plain);
    let mut protected = protected.context("无法加密本机 AI 对话")?;
    let parent = file.path.parent().context("AI 对话目录无效")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(protected.bytes())?;
    temp.as_file().sync_all()?;
    if existed {
        temp.persist(&file.path)?;
    } else {
        temp.persist_noclobber(&file.path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCOPE: &str = "私密笔记/文件名.md\0local\0model-a";
    const QUESTION: &str = "仅保存可见的提问 · αβγ";

    fn sample() -> Archive {
        Archive {
            active: "old".to_owned(),
            sessions: ["new", "old"]
                .map(|id| Session {
                    id: id.to_owned(),
                    turns: vec![StoredTurn {
                        user: QUESTION.into(),
                        assistant: format!("{id} 回复\n📎"),
                        steps: vec![StoredStep {
                            name: "read_lines".into(),
                            summary: "读取第 1–10 行".into(),
                            ok: true,
                        }],
                        changeset_summary: Some("1 处修改 · +2 / -1 行".into()),
                    }],
                })
                .into(),
        }
    }

    #[test]
    fn dpapi_round_trip_preserves_order_and_only_writes_ciphertext() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        assert!(load(dir, SCOPE)?.sessions.is_empty());
        assert!(!dir.join("chat").exists());
        let mut a = sample();
        save(dir, SCOPE, &a)?;
        let file = dir
            .join("chat")
            .join(format!("{:x}.bin", Sha256::digest(SCOPE.as_bytes())));
        let bytes = fs::read(&file)?;
        assert!(
            !bytes
                .windows(QUESTION.len())
                .any(|s| s == QUESTION.as_bytes())
        );
        assert!(load(dir, "another model")?.sessions.is_empty());
        let b = load(dir, SCOPE)?;
        assert_eq!(b.active, "old");
        assert_eq!(b.sessions.len(), 2);
        for (written, read) in a.sessions.iter().zip(b.sessions) {
            assert_eq!(written.id, read.id);
            assert_eq!(written.turns, read.turns);
        }
        a.sessions[0].turns.push(StoredTurn {
            user: "again".into(),
            assistant: "done".into(),
            ..Default::default()
        });
        save(dir, SCOPE, &a)?;
        assert_eq!(load(dir, SCOPE)?.sessions[0].turns, a.sessions[0].turns);
        assert_eq!(fs::read_dir(dir.join("chat"))?.count(), 1);
        save(dir, SCOPE, &Archive::default())?;
        assert!(!file.exists());
        assert!(load(dir, SCOPE)?.sessions.is_empty());
        Ok(())
    }

    #[test]
    fn reads_legacy_v1_archive_cleanly() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let file = ArchiveFile::new(dir, SCOPE);
        fs::create_dir_all(file.path.parent().unwrap())?;
        let legacy = serde_json::json!([
            1,
            {
                "active": "s1",
                "sessions": [{
                    "id": "s1",
                    "turns": [[QUESTION, "旧版回复"]]
                }]
            }
        ]);
        let mut plain = serde_json::to_vec(&legacy)?;
        let mut enc = file.crypt(&mut plain, true)?;
        fs::write(&file.path, enc.bytes())?;
        let loaded = load(dir, SCOPE)?;
        assert_eq!(loaded.active, "s1");
        assert_eq!(loaded.sessions[0].turns[0].user, QUESTION);
        assert_eq!(loaded.sessions[0].turns[0].assistant, "旧版回复");
        assert!(loaded.sessions[0].turns[0].steps.is_empty());
        assert!(loaded.sessions[0].turns[0].changeset_summary.is_none());
        Ok(())
    }

    #[test]
    fn copied_or_corrupt_history_is_never_replaced_or_deleted() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let other = "another-document";
        save(dir, SCOPE, &sample())?;
        let valid = fs::read(ArchiveFile::new(dir, SCOPE).path)?;
        let path = ArchiveFile::new(dir, other).path;
        for bad in [valid, Vec::new(), b"bad record".to_vec()] {
            fs::write(&path, &bad)?;
            assert!(load(dir, other).is_err());
            assert!(save(dir, other, &sample()).is_err());
            assert!(save(dir, other, &Archive::default()).is_err());
            assert_eq!(fs::read(&path)?, bad);
        }
        File::create(path)?.set_len(MAX_FILE as u64 + 1)?;
        assert!(load(dir, other).is_err());
        assert!(save(dir, other, &sample()).is_err());
        Ok(())
    }

    #[test]
    fn limits_bound_turn_bytes_and_preserve_the_previous_archive() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let mut a = sample();
        a.sessions[0].turns = vec![StoredTurn {
            user: "q".into(),
            assistant: "x".repeat(HISTORY_BYTES - 1),
            ..Default::default()
        }];
        save(dir, SCOPE, &a)?;
        let path = ArchiveFile::new(dir, SCOPE).path;
        let before = fs::read(&path)?;
        a.sessions[0].turns[0].assistant.push('é');
        assert!(save(dir, SCOPE, &a).is_err());
        a.sessions[0].turns = vec![
            StoredTurn {
                user: "q".into(),
                assistant: "a".into(),
                ..Default::default()
            };
            HISTORY_TURNS + 1
        ];
        assert!(save(dir, SCOPE, &a).is_err());
        a.sessions = (0..=MAX_SESSIONS)
            .map(|n| Session {
                id: n.to_string(),
                turns: vec![],
            })
            .collect();
        a.active = "0".into();
        assert!(save(dir, SCOPE, &a).is_err());
        a.sessions.pop();
        a.validate()?;
        a.sessions[1].id = a.active.clone();
        assert!(save(dir, SCOPE, &a).is_err());
        assert_eq!(fs::read(&path)?, before);
        Ok(())
    }
}
