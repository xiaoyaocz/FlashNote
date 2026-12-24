use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EtagSupport {
    Strong,
    Weak,
    #[default]
    None,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ServerCapabilities {
    pub etag: EtagSupport,
    pub if_match: bool,
    pub if_none_match: bool,
    pub depth_infinity: bool,
    pub move_method: bool,
    pub digest_auth: bool,
    pub probed_at: u64,
}

impl ServerCapabilities {
    pub fn conditional_writes(&self) -> bool {
        self.etag == EtagSupport::Strong && self.if_match && self.if_none_match
    }

    pub fn summary(&self) -> &'static str {
        if self.conditional_writes() {
            "强 ETag 条件写"
        } else if self.etag == EtagSupport::Weak {
            "兼容模式（弱 ETag）"
        } else {
            "兼容模式"
        }
    }
}
