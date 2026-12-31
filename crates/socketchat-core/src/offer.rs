//! What a file message says about a file. Apart from [`crate::files`], which
//! reads and writes files, so that messages build where there are none.

use serde::{Deserialize, Serialize};
use socketchat_proto::msg::FileId;

/// What a group member needs to fetch, open and check a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub id: FileId,
    pub name: String,
    pub size: u64,
    pub mime: String,
    pub sha256: [u8; 32],
    pub key: [u8; 32],
    pub nonce_prefix: [u8; 19],
}
