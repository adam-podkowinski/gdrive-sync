//! `.gdrive-sync.json`: the per-folder record of what was last synced.
//!
//! It stores, for each tracked path (relative, `/`-separated), the Drive file id
//! plus the local and remote fingerprints seen at the last successful sync. That
//! "base" lets the planner tell *which side* changed, so edits are never
//! silently overwritten.

use crate::error::{Error, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const STATE_FILE: &str = ".gdrive-sync.json";
pub const LOCK_FILE: &str = ".gdrive-sync.lock";
pub const TRASH_DIR: &str = ".gdrive-sync-trash";
pub const IGNORE_FILE: &str = ".gdriveignore";
/// Default parent folder in "My Drive", kept for compatibility with 0.1.
pub const DEFAULT_REMOTE_PARENT: &str = "GDrive Sync";
const STATE_VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Folder,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    #[serde(default)]
    pub size: u64,
    /// Local modification time, milliseconds since the Unix epoch.
    #[serde(default)]
    pub mtime_ms: i64,
    /// MD5 of the local content at last sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    /// Drive's `md5Checksum` at last sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_md5: Option<String>,
    /// Drive's `modifiedTime` at last sync (used for files without a checksum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_modified: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncState {
    pub version: u32,
    /// Drive id of the folder this directory is mirrored into.
    pub remote_root_id: String,
    #[serde(default)]
    pub remote_root_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<DateTime<Utc>>,
    #[serde(default)]
    pub files: BTreeMap<String, Entry>,
}

impl SyncState {
    pub fn new(remote_root_id: String, remote_root_name: String) -> Self {
        Self {
            version: STATE_VERSION,
            remote_root_id,
            remote_root_name,
            last_sync: None,
            files: BTreeMap::new(),
        }
    }

    pub fn path(dir: &Path) -> PathBuf {
        dir.join(STATE_FILE)
    }

    pub fn exists(dir: &Path) -> bool {
        Self::path(dir).is_file()
    }

    /// Loads the state, transparently upgrading the 0.1 format.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = Self::path(dir);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotInitialised(dir.to_path_buf()))
            }
            Err(e) => return Err(Error::io(&path)(e)),
        };
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| Error::State {
            path: path.clone(),
            msg: e.to_string(),
        })?;
        if value.get("version").is_none() {
            return migrate_v1(dir, &value).ok_or_else(|| Error::State {
                path,
                msg: "old-format state file has no entry for the folder itself; delete it and run `gdrive-sync init`".into(),
            });
        }
        serde_json::from_value(value).map_err(|e| Error::State {
            path,
            msg: e.to_string(),
        })
    }

    /// Writes atomically (temp file + rename) so a crash never leaves a torn file.
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = Self::path(dir);
        let tmp = dir.join(format!("{STATE_FILE}.tmp"));
        let text = serde_json::to_string_pretty(self).map_err(|e| Error::Other(e.to_string()))?;
        fs::write(&tmp, text).map_err(Error::io(&tmp))?;
        fs::rename(&tmp, &path).map_err(Error::io(&path))
    }

    /// Removes `rel` and everything below it.
    pub fn remove_tree(&mut self, rel: &str) {
        let prefix = format!("{rel}/");
        self.files
            .retain(|k, _| k != rel && !k.starts_with(&prefix));
    }
}

/// 0.1 stored `{ "files": { "<absolute path>": { "id", "path", "last_modified" } } }`
/// with the synced directory itself as one of the keys. No checksums were kept,
/// so migrated files get `md5: None` and are compared by content.
fn migrate_v1(dir: &Path, value: &serde_json::Value) -> Option<SyncState> {
    let files = value.get("files")?.as_object()?;
    let mut root_id = None;
    let mut state = SyncState::new(String::new(), dir_name(dir));
    for (abs, entry) in files {
        let id = entry.get("id")?.as_str()?.to_string();
        let abs = PathBuf::from(abs);
        let Ok(rel) = abs.strip_prefix(dir) else {
            continue;
        };
        let rel = rel_to_string(rel);
        if rel.is_empty() {
            root_id = Some(id);
            continue;
        }
        let kind = if abs.is_dir() {
            Kind::Folder
        } else {
            Kind::File
        };
        state.files.insert(
            rel,
            Entry {
                id,
                kind,
                size: 0,
                mtime_ms: 0,
                md5: None,
                remote_md5: None,
                remote_modified: None,
            },
        );
    }
    state.remote_root_id = root_id?;
    Some(state)
}

pub fn dir_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sync".to_string())
}

/// Converts a relative path to the portable `a/b/c` form used as state keys.
pub fn rel_to_string(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Parent of a `/`-separated relative path (`""` for top-level items).
pub fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

pub fn name_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(_, n)| n).unwrap_or(rel)
}

pub fn is_under(rel: &str, ancestor: &str) -> bool {
    ancestor.is_empty()
        || rel
            .strip_prefix(ancestor)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// True if `rel` or one of its ancestors is in `set` (O(depth · log n)).
pub fn under_any(rel: &str, set: &std::collections::BTreeSet<String>) -> bool {
    let mut p = rel;
    while !p.is_empty() {
        if set.contains(p) {
            return true;
        }
        p = parent_of(p);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_helpers() {
        assert_eq!(parent_of("a/b/c.txt"), "a/b");
        assert_eq!(parent_of("c.txt"), "");
        assert_eq!(name_of("a/b/c.txt"), "c.txt");
        assert!(is_under("a/b", "a"));
        assert!(!is_under("ab", "a"));
        assert!(is_under("x", ""));
    }

    #[test]
    fn roundtrip_and_migration() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::create_dir(dir.join("sub")).unwrap();
        let legacy = serde_json::json!({ "files": {
            dir.to_str().unwrap(): {"id": "ROOT", "path": dir, "last_modified": {"secs_since_epoch": 1, "nanos_since_epoch": 0}},
            dir.join("sub").to_str().unwrap(): {"id": "SUB", "path": "x", "last_modified": {"secs_since_epoch": 1, "nanos_since_epoch": 0}},
            dir.join("sub/a.txt").to_str().unwrap(): {"id": "A", "path": "x", "last_modified": {"secs_since_epoch": 1, "nanos_since_epoch": 0}},
        }});
        fs::write(SyncState::path(dir), legacy.to_string()).unwrap();
        let s = SyncState::load(dir).unwrap();
        assert_eq!(s.remote_root_id, "ROOT");
        assert_eq!(s.files["sub"].kind, Kind::Folder);
        assert_eq!(s.files["sub/a.txt"].id, "A");
        s.save(dir).unwrap();
        assert_eq!(SyncState::load(dir).unwrap(), s);
    }

    #[test]
    fn missing_state_is_not_initialised() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            SyncState::load(tmp.path()),
            Err(Error::NotInitialised(_))
        ));
    }
}
