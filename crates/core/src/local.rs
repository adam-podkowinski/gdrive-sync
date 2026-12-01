//! Scanning the local directory and applying `.gdriveignore` rules.

use crate::error::{Error, Result};
use crate::state::{rel_to_string, Kind, IGNORE_FILE, LOCK_FILE, STATE_FILE, TRASH_DIR};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use md5::{Digest, Md5};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Patterns ignored unless re-included with `!pattern` in `.gdriveignore`.
pub const DEFAULT_IGNORES: &[&str] = &[
    ".git/",
    ".hg/",
    ".svn/",
    "node_modules/",
    "__pycache__/",
    ".venv/",
    "target/",
    ".DS_Store",
    "Thumbs.db",
    "desktop.ini",
    "~$*",
    "*.swp",
    "*.swx",
    "*~",
    "*.gdrive-sync-part",
];

/// Template written by `gdrive-sync ignore init`.
pub const IGNORE_TEMPLATE: &str = "\
# .gdriveignore — paths gdrive-sync should never upload or download.
# Same syntax as .gitignore. Later lines win, so `!pattern` re-includes.
#
# Built-in defaults (already ignored, listed for reference):
#   .git/ .hg/ .svn/ node_modules/ __pycache__/ .venv/ target/
#   .DS_Store Thumbs.db desktop.ini ~$* *.swp *.swx *~
#
# Examples:
# build/
# dist/
# *.log
# .env
# !target/   # sync target/ after all
";

/// Ignore rules for one sync root. Internal files are always excluded.
pub struct Ignore {
    matcher: Gitignore,
}

impl Ignore {
    pub fn load(root: &Path) -> Result<Self> {
        let mut b = GitignoreBuilder::new(root);
        for pat in DEFAULT_IGNORES {
            b.add_line(None, pat)
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        let file = root.join(IGNORE_FILE);
        if file.is_file() {
            let text = fs::read_to_string(&file).map_err(Error::io(&file))?;
            for (n, line) in text.lines().enumerate() {
                b.add_line(Some(file.clone()), line).map_err(|e| {
                    Error::Other(format!(
                        "{}:{}: invalid pattern: {e}",
                        file.display(),
                        n + 1
                    ))
                })?;
            }
        }
        Ok(Self {
            matcher: b.build().map_err(|e| Error::Other(e.to_string()))?,
        })
    }

    /// `rel` is a `/`-separated path relative to the sync root.
    pub fn is_ignored(&self, rel: &str, is_dir: bool) -> bool {
        let first = rel.split('/').next().unwrap_or("");
        if first == TRASH_DIR
            || rel == STATE_FILE
            || rel == LOCK_FILE
            || rel == format!("{STATE_FILE}.tmp")
        {
            return true;
        }
        self.matcher
            .matched_path_or_any_parents(Path::new(rel), is_dir)
            .is_ignore()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalEntry {
    pub kind: Kind,
    pub size: u64,
    pub mtime_ms: i64,
    /// Filled in lazily by the engine, only when the file might have changed.
    pub md5: Option<String>,
}

/// Lists every non-ignored file and folder under `root`. Symlinks are skipped.
pub fn scan(root: &Path, ignore: &Ignore) -> Result<BTreeMap<String, LocalEntry>> {
    Ok(scan_all(root, ignore)?.0)
}

/// Like [`scan`], plus the paths that exist but are not synced (ignored, symlinks…).
pub fn scan_all(
    root: &Path,
    ignore: &Ignore,
) -> Result<(BTreeMap<String, LocalEntry>, Vec<String>)> {
    let mut skipped = Vec::new();
    let mut out = BTreeMap::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = fs::read_dir(&dir).map_err(Error::io(&dir))?;
        for item in rd {
            let item = item.map_err(Error::io(&dir))?;
            let path = item.path();
            let meta = fs::symlink_metadata(&path).map_err(Error::io(&path))?;
            let rel = rel_to_string(path.strip_prefix(root).unwrap_or(&path));
            let is_dir = meta.is_dir();
            if meta.file_type().is_symlink() || ignore.is_ignored(&rel, is_dir) {
                skipped.push(rel);
                continue;
            }
            if is_dir {
                stack.push(path);
                out.insert(
                    rel,
                    LocalEntry {
                        kind: Kind::Folder,
                        size: 0,
                        mtime_ms: 0,
                        md5: None,
                    },
                );
            } else if meta.is_file() {
                out.insert(
                    rel,
                    LocalEntry {
                        kind: Kind::File,
                        size: meta.len(),
                        mtime_ms: mtime_ms(&meta),
                        md5: None,
                    },
                );
            }
        }
    }
    Ok((out, skipped))
}

pub fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Hex MD5 of a file, the same digest Drive reports as `md5Checksum`.
pub fn file_md5(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path).map_err(Error::io(path))?;
    let mut hasher = Md5::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(Error::io(path))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn abs_path(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_respects_defaults_and_ignore_file() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        for d in ["src", "node_modules/pkg", ".git", "build", "target"] {
            fs::create_dir_all(r.join(d)).unwrap();
        }
        for f in [
            "src/main.rs",
            "node_modules/pkg/i.js",
            ".git/HEAD",
            "build/out",
            "a.log",
            "keep.txt",
            "target/x",
            STATE_FILE,
        ] {
            fs::write(r.join(f), "x").unwrap();
        }
        fs::write(r.join(IGNORE_FILE), "build/\n*.log\n!target/\n").unwrap();
        let ig = Ignore::load(r).unwrap();
        let keys: Vec<_> = scan(r, &ig).unwrap().into_keys().collect();
        assert_eq!(
            keys,
            vec![
                IGNORE_FILE,
                "keep.txt",
                "src",
                "src/main.rs",
                "target",
                "target/x"
            ]
        );
    }

    #[test]
    fn md5_matches_known_digest() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("f");
        fs::write(&p, "hello").unwrap();
        assert_eq!(file_md5(&p).unwrap(), "5d41402abc4b2a76b9719d911017c592");
    }
}
