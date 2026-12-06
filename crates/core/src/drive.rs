//! [`Remote`] implementation backed by the Google Drive v3 API.

use crate::error::{Error, Result};
use crate::remote::{Remote, RemoteEntry, RemoteTree, FOLDER_MIME};
use crate::state::Kind;
use async_trait::async_trait;
use google_drive3::api::{File, Scope};
use google_drive3::hyper::body::HttpBody;
use google_drive3::hyper::client::HttpConnector;
use google_drive3::hyper_rustls::HttpsConnector;
use google_drive3::DriveHub;
use std::path::Path;
use tokio::io::AsyncWriteExt;

pub type Hub = DriveHub<HttpsConnector<HttpConnector>>;

const FILE_FIELDS: &str = "id,name,mimeType,md5Checksum,size,modifiedTime,trashed";
/// Files larger than this use the resumable upload protocol.
const RESUMABLE_THRESHOLD: u64 = 5 * 1024 * 1024;

pub struct DriveRemote {
    hub: Hub,
}

impl DriveRemote {
    pub fn new(hub: Hub) -> Self {
        Self { hub }
    }
}

/// Escapes a value for use inside a single-quoted Drive query string.
pub fn escape_query(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

fn to_entry(f: &File) -> Result<RemoteEntry> {
    let id =
        f.id.clone()
            .ok_or_else(|| Error::Drive("response without file id".into()))?;
    let kind = if f.mime_type.as_deref() == Some(FOLDER_MIME) {
        Kind::Folder
    } else {
        Kind::File
    };
    Ok(RemoteEntry {
        id,
        kind,
        size: f.size.map(|s| s.max(0) as u64),
        md5: f.md5_checksum.clone(),
        modified: f.modified_time.map(|t| t.to_rfc3339()),
        mime: f.mime_type.clone(),
    })
}

fn guess_mime(path: &Path) -> mime_guess::mime::Mime {
    mime_guess::from_path(path).first_or_octet_stream()
}

#[async_trait]
impl Remote for DriveRemote {
    async fn whoami(&self) -> Result<String> {
        let (_, about) = self
            .hub
            .about()
            .get()
            .add_scope(Scope::Full)
            .param("fields", "user")
            .doit()
            .await?;
        Ok(about
            .user
            .and_then(|u| u.email_address.or(u.display_name))
            .unwrap_or_else(|| "unknown account".into()))
    }

    async fn ensure_folder_path(&self, names: &[&str]) -> Result<String> {
        let mut parent = "root".to_string();
        for name in names {
            let q = format!(
                "name = '{}' and '{}' in parents and mimeType = '{FOLDER_MIME}' and trashed = false",
                escape_query(name),
                escape_query(&parent)
            );
            let (_, list) = self
                .hub
                .files()
                .list()
                .q(&q)
                .add_scope(Scope::Full)
                .param("fields", "files(id)")
                .page_size(1)
                .doit()
                .await?;
            let found = list
                .files
                .unwrap_or_default()
                .into_iter()
                .find_map(|f| f.id);
            parent = match found {
                Some(id) => id,
                None => self.create_folder(name, &parent).await?.id,
            };
        }
        Ok(parent)
    }

    async fn folder_exists(&self, id: &str) -> Result<bool> {
        match self
            .hub
            .files()
            .get(id)
            .add_scope(Scope::Full)
            .param("fields", "id,trashed,mimeType")
            .supports_all_drives(true)
            .doit()
            .await
        {
            Ok((_, f)) => {
                Ok(f.trashed != Some(true) && f.mime_type.as_deref() == Some(FOLDER_MIME))
            }
            Err(google_drive3::Error::BadRequest(v))
                if v.to_string().contains("404") || v.to_string().contains("notFound") =>
            {
                Ok(false)
            }
            Err(google_drive3::Error::Failure(r)) if r.status() == 404 => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    async fn list_tree(&self, root_id: &str) -> Result<RemoteTree> {
        let mut tree = RemoteTree::default();
        let mut queue = vec![(String::new(), root_id.to_string())];
        while let Some((prefix, folder_id)) = queue.pop() {
            let mut page_token: Option<String> = None;
            loop {
                let q = format!(
                    "'{}' in parents and trashed = false",
                    escape_query(&folder_id)
                );
                let mut call = self
                    .hub
                    .files()
                    .list()
                    .q(&q)
                    .page_size(1000)
                    .supports_all_drives(true)
                    .include_items_from_all_drives(true)
                    .add_scope(Scope::Full)
                    .param("fields", &format!("nextPageToken,files({FILE_FIELDS})"));
                if let Some(t) = &page_token {
                    call = call.page_token(t);
                }
                let (_, list) = call.doit().await?;
                for f in list.files.unwrap_or_default() {
                    let name = f.name.clone().unwrap_or_default();
                    let rel = if prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{prefix}/{name}")
                    };
                    if name.is_empty()
                        || name.contains(['/', '\\', '\0'])
                        || (cfg!(windows) && name.contains(':'))
                        || name == "."
                        || name == ".."
                    {
                        tree.warnings.push(format!(
                            "skipping remote item with unsupported name: {rel:?}"
                        ));
                        continue;
                    }
                    let entry = to_entry(&f)?;
                    if tree.entries.contains_key(&rel) {
                        tree.warnings.push(format!(
                            "Drive has several items named {rel:?}; only the first is synced — rename the duplicates in Drive"
                        ));
                        continue;
                    }
                    if entry.kind == Kind::Folder {
                        queue.push((rel.clone(), entry.id.clone()));
                    }
                    tree.entries.insert(rel, entry);
                }
                page_token = list.next_page_token;
                if page_token.is_none() {
                    break;
                }
            }
        }
        Ok(tree)
    }

    async fn create_folder(&self, name: &str, parent_id: &str) -> Result<RemoteEntry> {
        let file = File {
            name: Some(name.to_string()),
            mime_type: Some(FOLDER_MIME.to_string()),
            parents: Some(vec![parent_id.to_string()]),
            ..Default::default()
        };
        let (_, f) = self
            .hub
            .files()
            .create(file)
            .supports_all_drives(true)
            .add_scope(Scope::Full)
            .param("fields", FILE_FIELDS)
            .upload(
                std::io::Cursor::new(Vec::<u8>::new()),
                FOLDER_MIME.parse().expect("valid mime"),
            )
            .await?;
        to_entry(&f)
    }

    async fn upload(&self, name: &str, parent_id: &str, local: &Path) -> Result<RemoteEntry> {
        let reader = std::fs::File::open(local).map_err(Error::io(local))?;
        let size = reader.metadata().map(|m| m.len()).unwrap_or(0);
        let file = File {
            name: Some(name.to_string()),
            parents: Some(vec![parent_id.to_string()]),
            ..Default::default()
        };
        let call = self
            .hub
            .files()
            .create(file)
            .supports_all_drives(true)
            .add_scope(Scope::Full)
            .param("fields", FILE_FIELDS);
        let (_, f) = if size > RESUMABLE_THRESHOLD {
            call.upload_resumable(reader, guess_mime(local)).await?
        } else {
            call.upload(reader, guess_mime(local)).await?
        };
        to_entry(&f)
    }

    async fn update(&self, id: &str, local: &Path) -> Result<RemoteEntry> {
        let reader = std::fs::File::open(local).map_err(Error::io(local))?;
        let size = reader.metadata().map(|m| m.len()).unwrap_or(0);
        let call = self
            .hub
            .files()
            .update(File::default(), id)
            .supports_all_drives(true)
            .add_scope(Scope::Full)
            .param("fields", FILE_FIELDS);
        let (_, f) = if size > RESUMABLE_THRESHOLD {
            call.upload_resumable(reader, guess_mime(local)).await?
        } else {
            call.upload(reader, guess_mime(local)).await?
        };
        to_entry(&f)
    }

    async fn download(&self, id: &str, dest: &Path) -> Result<()> {
        let (resp, _) = self
            .hub
            .files()
            .get(id)
            .supports_all_drives(true)
            .add_scope(Scope::Full)
            .param("alt", "media")
            .doit()
            .await?;
        // Stream into a sibling temp file and rename, so a failed download never
        // truncates the existing local copy.
        let part = dest.with_file_name(format!(
            ".{}.gdrive-sync-part",
            dest.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        ));
        let mut out = tokio::fs::File::create(&part)
            .await
            .map_err(Error::io(&part))?;
        let mut body = resp.into_body();
        while let Some(chunk) = body.data().await {
            let chunk = chunk.map_err(|e| Error::Drive(format!("download interrupted: {e}")))?;
            out.write_all(&chunk).await.map_err(Error::io(&part))?;
        }
        out.flush().await.map_err(Error::io(&part))?;
        drop(out);
        tokio::fs::rename(&part, dest)
            .await
            .map_err(Error::io(dest))
    }

    async fn trash(&self, id: &str) -> Result<()> {
        let file = File {
            trashed: Some(true),
            ..Default::default()
        };
        self.hub
            .files()
            .update(file, id)
            .supports_all_drives(true)
            .add_scope(Scope::Full)
            .param("fields", "id")
            .doit_without_upload()
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::escape_query;

    #[test]
    fn escapes_quotes_and_backslashes() {
        assert_eq!(escape_query(r"it's a\b"), r"it\'s a\\b");
    }
}
