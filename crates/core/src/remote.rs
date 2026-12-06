//! Abstraction over the remote side, so the engine can be tested without Google.

use crate::error::{Error, Result};
use crate::state::Kind;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::Path;

pub const FOLDER_MIME: &str = "application/vnd.google-apps.folder";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub id: String,
    pub kind: Kind,
    pub size: Option<u64>,
    pub md5: Option<String>,
    pub modified: Option<String>,
    pub mime: Option<String>,
}

impl RemoteEntry {
    /// Google Docs/Sheets/Slides etc. have no binary content to download.
    pub fn is_google_native(&self) -> bool {
        self.kind == Kind::File
            && self
                .mime
                .as_deref()
                .is_some_and(|m| m.starts_with("application/vnd.google-apps."))
    }
}

#[derive(Default, Debug)]
pub struct RemoteTree {
    pub entries: BTreeMap<String, RemoteEntry>,
    /// Human-readable notes (duplicate names, unsupported names…).
    pub warnings: Vec<String>,
}

#[async_trait]
pub trait Remote: Send + Sync {
    async fn whoami(&self) -> Result<String>;
    /// Finds or creates the folder chain `names` starting at "My Drive"; returns the last id.
    async fn ensure_folder_path(&self, names: &[&str]) -> Result<String>;
    /// `Ok(false)` when the folder is missing or trashed.
    async fn folder_exists(&self, id: &str) -> Result<bool>;
    async fn list_tree(&self, root_id: &str) -> Result<RemoteTree>;
    async fn create_folder(&self, name: &str, parent_id: &str) -> Result<RemoteEntry>;
    async fn upload(&self, name: &str, parent_id: &str, local: &Path) -> Result<RemoteEntry>;
    async fn update(&self, id: &str, local: &Path) -> Result<RemoteEntry>;
    async fn download(&self, id: &str, dest: &Path) -> Result<()>;
    /// Moves to the Drive trash (recoverable for 30 days), never hard-deletes.
    async fn trash(&self, id: &str) -> Result<()>;
}

pub fn folder_url(id: &str) -> String {
    format!("https://drive.google.com/drive/folders/{id}")
}

pub fn file_url(id: &str) -> String {
    format!("https://drive.google.com/file/d/{id}/view")
}

/// In-memory [`Remote`] used by the test-suite (and handy for experiments).
pub mod memory {
    use super::*;
    use md5::{Digest, Md5};
    use std::sync::Mutex;

    #[derive(Clone, Debug)]
    pub struct Node {
        pub name: String,
        pub parent: String,
        pub kind: Kind,
        pub content: Vec<u8>,
        pub trashed: bool,
        pub mime: Option<String>,
        pub version: u64,
    }

    #[derive(Default)]
    pub struct MemoryRemote {
        pub nodes: Mutex<BTreeMap<String, Node>>,
        next: Mutex<u64>,
    }

    impl MemoryRemote {
        pub fn new() -> Self {
            Self::default()
        }

        fn new_id(&self) -> String {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            format!("id{n}")
        }

        fn entry(id: &str, n: &Node) -> RemoteEntry {
            let md5 = (n.kind == Kind::File && n.mime.is_none())
                .then(|| hex::encode(Md5::digest(&n.content)));
            RemoteEntry {
                id: id.to_string(),
                kind: n.kind,
                size: Some(n.content.len() as u64),
                md5,
                modified: Some(format!("v{}", n.version)),
                mime: n
                    .mime
                    .clone()
                    .or_else(|| (n.kind == Kind::Folder).then(|| FOLDER_MIME.to_string())),
            }
        }

        /// Test helper: put a file at a `/`-separated path under `root`, creating folders.
        pub fn put(&self, root: &str, rel: &str, content: &[u8]) -> String {
            let mut parent = root.to_string();
            let parts: Vec<&str> = rel.split('/').collect();
            for (i, part) in parts.iter().enumerate() {
                let last = i == parts.len() - 1;
                let existing = self
                    .nodes
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(_, n)| n.parent == parent && n.name == *part && !n.trashed)
                    .map(|(id, _)| id.clone());
                let id = match existing {
                    Some(id) => {
                        if last {
                            let mut nodes = self.nodes.lock().unwrap();
                            let n = nodes.get_mut(&id).unwrap();
                            n.content = content.to_vec();
                            n.version += 1;
                        }
                        id
                    }
                    None => {
                        let id = self.new_id();
                        self.nodes.lock().unwrap().insert(
                            id.clone(),
                            Node {
                                name: part.to_string(),
                                parent: parent.clone(),
                                kind: if last { Kind::File } else { Kind::Folder },
                                content: if last { content.to_vec() } else { vec![] },
                                trashed: false,
                                mime: None,
                                version: 1,
                            },
                        );
                        id
                    }
                };
                parent = id;
            }
            parent
        }

        pub fn content_at(&self, root: &str, rel: &str) -> Option<Vec<u8>> {
            let nodes = self.nodes.lock().unwrap();
            let mut cur = root.to_string();
            for part in rel.split('/') {
                cur = nodes
                    .iter()
                    .find(|(_, n)| n.parent == cur && n.name == part && !n.trashed)
                    .map(|(id, _)| id.clone())?;
            }
            Some(nodes[&cur].content.clone())
        }

        pub fn trash_path(&self, root: &str, rel: &str) {
            let id = {
                let nodes = self.nodes.lock().unwrap();
                let mut cur = root.to_string();
                for part in rel.split('/') {
                    cur = nodes
                        .iter()
                        .find(|(_, n)| n.parent == cur && n.name == part && !n.trashed)
                        .map(|(id, _)| id.clone())
                        .expect("path exists");
                }
                cur
            };
            self.nodes.lock().unwrap().get_mut(&id).unwrap().trashed = true;
        }
    }

    #[async_trait]
    impl Remote for MemoryRemote {
        async fn whoami(&self) -> Result<String> {
            Ok("tester@example.com".into())
        }

        async fn ensure_folder_path(&self, names: &[&str]) -> Result<String> {
            let mut parent = "root".to_string();
            for name in names {
                let found = self
                    .nodes
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(_, n)| {
                        n.parent == parent
                            && n.name == *name
                            && n.kind == Kind::Folder
                            && !n.trashed
                    })
                    .map(|(id, _)| id.clone());
                parent = match found {
                    Some(id) => id,
                    None => self.create_folder(name, &parent).await?.id,
                };
            }
            Ok(parent)
        }

        async fn folder_exists(&self, id: &str) -> Result<bool> {
            Ok(self
                .nodes
                .lock()
                .unwrap()
                .get(id)
                .is_some_and(|n| !n.trashed))
        }

        async fn list_tree(&self, root_id: &str) -> Result<RemoteTree> {
            let nodes = self.nodes.lock().unwrap();
            let mut tree = RemoteTree::default();
            let mut queue = vec![(String::new(), root_id.to_string())];
            while let Some((prefix, pid)) = queue.pop() {
                for (id, n) in nodes.iter().filter(|(_, n)| n.parent == pid && !n.trashed) {
                    let rel = if prefix.is_empty() {
                        n.name.clone()
                    } else {
                        format!("{prefix}/{}", n.name)
                    };
                    if n.kind == Kind::Folder {
                        queue.push((rel.clone(), id.clone()));
                    }
                    tree.entries.insert(rel, Self::entry(id, n));
                }
            }
            Ok(tree)
        }

        async fn create_folder(&self, name: &str, parent_id: &str) -> Result<RemoteEntry> {
            let id = self.new_id();
            let node = Node {
                name: name.into(),
                parent: parent_id.into(),
                kind: Kind::Folder,
                content: vec![],
                trashed: false,
                mime: None,
                version: 1,
            };
            let e = Self::entry(&id, &node);
            self.nodes.lock().unwrap().insert(id, node);
            Ok(e)
        }

        async fn upload(&self, name: &str, parent_id: &str, local: &Path) -> Result<RemoteEntry> {
            let content = std::fs::read(local).map_err(Error::io(local))?;
            let id = self.new_id();
            let node = Node {
                name: name.into(),
                parent: parent_id.into(),
                kind: Kind::File,
                content,
                trashed: false,
                mime: None,
                version: 1,
            };
            let e = Self::entry(&id, &node);
            self.nodes.lock().unwrap().insert(id, node);
            Ok(e)
        }

        async fn update(&self, id: &str, local: &Path) -> Result<RemoteEntry> {
            let content = std::fs::read(local).map_err(Error::io(local))?;
            let mut nodes = self.nodes.lock().unwrap();
            let n = nodes
                .get_mut(id)
                .ok_or_else(|| Error::Drive(format!("file {id} not found")))?;
            n.content = content;
            n.version += 1;
            Ok(Self::entry(id, n))
        }

        async fn download(&self, id: &str, dest: &Path) -> Result<()> {
            let content = self
                .nodes
                .lock()
                .unwrap()
                .get(id)
                .map(|n| n.content.clone())
                .ok_or_else(|| Error::Drive(format!("file {id} not found")))?;
            std::fs::write(dest, content).map_err(Error::io(dest))
        }

        async fn trash(&self, id: &str) -> Result<()> {
            let mut nodes = self.nodes.lock().unwrap();
            let n = nodes
                .get_mut(id)
                .ok_or_else(|| Error::Drive(format!("file {id} not found")))?;
            n.trashed = true;
            // Drive hides the descendants of a trashed folder too.
            let ids: Vec<String> = nodes.keys().cloned().collect();
            let mut changed = true;
            while changed {
                changed = false;
                for i in &ids {
                    let parent = nodes[i].parent.clone();
                    if !nodes[i].trashed && nodes.get(&parent).is_some_and(|p| p.trashed) {
                        nodes.get_mut(i).unwrap().trashed = true;
                        changed = true;
                    }
                }
            }
            Ok(())
        }
    }
}
