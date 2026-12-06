//! Runs a sync: scan → plan → execute, emitting [`Event`]s for UIs.

use crate::error::{Error, Result};
use crate::local::{self, abs_path, file_md5, Ignore, LocalEntry};
use crate::plan::{self, Action, ActionKind, ConflictPolicy, Mode, PlanOptions};
use crate::remote::{Remote, RemoteEntry};
use crate::state::{
    self, name_of, parent_of, Entry, Kind, SyncState, DEFAULT_REMOTE_PARENT, LOCK_FILE, TRASH_DIR,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug)]
pub struct SyncOptions {
    pub mode: Mode,
    pub conflict: ConflictPolicy,
    pub dry_run: bool,
    pub deletes: bool,
    pub only: Vec<String>,
    /// Allow a run to delete more than half of the tracked items.
    pub allow_mass_delete: bool,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            mode: Mode::Sync,
            conflict: ConflictPolicy::Skip,
            dry_run: false,
            deletes: true,
            only: vec![],
            allow_mass_delete: false,
        }
    }
}

#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub uploaded: usize,
    pub updated: usize,
    pub downloaded: usize,
    pub folders_created: usize,
    pub trashed_remote: usize,
    pub deleted_local: usize,
    pub conflict_copies: usize,
    pub conflicts: Vec<String>,
    pub failed: usize,
    pub dry_run: bool,
}

impl Summary {
    pub fn changes(&self) -> usize {
        self.uploaded
            + self.updated
            + self.downloaded
            + self.folders_created
            + self.trashed_remote
            + self.deleted_local
            + self.conflict_copies
    }
    pub fn is_clean(&self) -> bool {
        self.failed == 0 && self.conflicts.is_empty()
    }
}

/// Progress notifications. Serialized as one JSON object per line by the CLI
/// (`--json`), which is the protocol the VS Code extension consumes.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Scanning { dir: String },
    Warning { message: String },
    Planned { actions: Vec<Action> },
    ActionStarted { action: Action },
    ActionDone { action: Action },
    ActionFailed { action: Action, error: String },
    Finished { summary: Summary },
}

pub type EventSink<'a> = &'a mut (dyn FnMut(Event) + Send);

/// Exclusive per-directory lock so a watcher and a manual run never collide.
struct DirLock(PathBuf);

impl DirLock {
    /// Keeps a long run from looking stale to other processes.
    fn touch(&self) {
        let _ = fs::write(&self.0, std::process::id().to_string());
    }

    fn acquire(dir: &Path) -> Result<Self> {
        let path = dir.join(LOCK_FILE);
        for _ in 0..2 {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => {
                    let _ = fs::write(&path, std::process::id().to_string());
                    return Ok(Self(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| SystemTime::now().duration_since(t).ok())
                        .is_some_and(|age| age > Duration::from_secs(3600));
                    if !stale {
                        return Err(Error::Locked(dir.to_path_buf()));
                    }
                    let _ = fs::remove_file(&path);
                }
                Err(e) => return Err(Error::io(&path)(e)),
            }
        }
        Err(Error::Locked(dir.to_path_buf()))
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[derive(Clone, Debug, Default)]
pub struct InitOptions {
    /// Name of the Drive folder (default: the local directory name).
    pub name: Option<String>,
    /// Bind to an existing Drive folder id instead of `GDrive Sync/<name>`.
    pub folder_id: Option<String>,
    /// Re-initialise even if the directory is already set up.
    pub force: bool,
}

/// Links `dir` to a Drive folder and writes `.gdrive-sync.json`.
pub async fn init(dir: &Path, remote: &dyn Remote, opts: InitOptions) -> Result<SyncState> {
    if !dir.is_dir() {
        return Err(Error::Other(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    if !opts.force && SyncState::exists(dir) {
        return SyncState::load(dir);
    }
    let name = opts.name.clone().unwrap_or_else(|| state::dir_name(dir));
    let id = match &opts.folder_id {
        Some(id) => {
            if !remote.folder_exists(id).await? {
                return Err(Error::Other(format!(
                    "Drive folder {id} not found (or it is not a folder you can access)"
                )));
            }
            id.clone()
        }
        None => {
            remote
                .ensure_folder_path(&[DEFAULT_REMOTE_PARENT, &name])
                .await?
        }
    };
    let state = SyncState::new(id, name);
    state.save(dir)?;
    Ok(state)
}

struct Snapshot {
    state: SyncState,
    local: BTreeMap<String, LocalEntry>,
    remote: BTreeMap<String, RemoteEntry>,
    actions: Vec<Action>,
}

async fn snapshot(
    dir: &Path,
    remote: &dyn Remote,
    opts: &SyncOptions,
    emit: EventSink<'_>,
) -> Result<Snapshot> {
    let state = SyncState::load(dir)?;
    emit(Event::Scanning {
        dir: dir.display().to_string(),
    });
    if !remote.folder_exists(&state.remote_root_id).await? {
        return Err(Error::RemoteRootMissing);
    }
    let ignore = Ignore::load(dir)?;
    let (mut local, skipped) = local::scan_all(dir, &ignore)?;
    let on_disk: BTreeSet<String> = local.keys().chain(&skipped).cloned().collect();
    let tree = remote.list_tree(&state.remote_root_id).await?;
    let remote_all: BTreeSet<String> = tree.entries.keys().cloned().collect();
    for w in tree.warnings {
        emit(Event::Warning { message: w });
    }

    let mut remote_entries = BTreeMap::new();
    // A path occupied by something we do not sync (e.g. a symlink) is left alone.
    let mut skip: BTreeSet<String> = skipped.into_iter().collect();
    for (rel, e) in tree.entries {
        if ignore.is_ignored(&rel, e.kind == Kind::Folder) {
            continue;
        }
        if e.is_google_native() {
            emit(Event::Warning {
                message: format!(
                    "skipping {rel:?}: Google Docs/Sheets/Slides files cannot be synced as files"
                ),
            });
            skip.insert(rel);
            continue;
        }
        remote_entries.insert(rel, e);
    }
    let is_skipped = |k: &str| state::under_any(k, &skip);
    remote_entries.retain(|k, _| !is_skipped(k));
    let mut base = state.files.clone();
    base.retain(|k, _| !is_skipped(k));
    local.retain(|k, _| !is_skipped(k));

    for rel in plan::needs_hash(&local, &base, &remote_entries) {
        let path = abs_path(dir, &rel);
        let md5 = tokio::task::spawn_blocking(move || file_md5(&path))
            .await
            .map_err(|e| Error::Other(e.to_string()))??;
        if let Some(l) = local.get_mut(&rel) {
            l.md5 = Some(md5);
        }
    }

    let popts = PlanOptions {
        mode: opts.mode,
        conflict: opts.conflict,
        deletes: opts.deletes,
        only: opts.only.clone(),
    };
    let actions = plan::plan(
        &local,
        &base,
        &remote_entries,
        &remote_all,
        &on_disk,
        &popts,
    );

    let deletes = actions
        .iter()
        .filter(|a| a.kind.is_delete() || a.detail.as_deref() == Some(plan::WITH_PARENT))
        .count();
    let total = state.files.len();
    if !opts.allow_mass_delete && deletes > 10 && deletes * 2 > total {
        if !opts.dry_run {
            return Err(Error::MassDelete {
                count: deletes,
                total,
            });
        }
        // A preview still shows the plan, so the user can see what would go.
        emit(Event::Warning {
            message: format!(
                "a real run would be refused: it deletes {deletes} of {total} tracked items \
                 (pass --allow-mass-delete if that is intended)"
            ),
        });
    }
    Ok(Snapshot {
        state,
        local,
        remote: remote_entries,
        actions,
    })
}

/// What would change, without touching anything.
pub async fn status(dir: &Path, remote: &dyn Remote, opts: &SyncOptions) -> Result<Vec<Action>> {
    let mut sink = |_e: Event| {};
    let o = SyncOptions {
        allow_mass_delete: true,
        ..opts.clone()
    };
    Ok(snapshot(dir, remote, &o, &mut sink)
        .await?
        .actions
        .into_iter()
        .filter(|a| a.kind.is_visible())
        .collect())
}

pub async fn sync(
    dir: &Path,
    remote: &dyn Remote,
    opts: &SyncOptions,
    emit: EventSink<'_>,
) -> Result<Summary> {
    let lock = DirLock::acquire(dir)?;
    let Snapshot {
        mut state,
        local,
        remote: remote_entries,
        actions,
    } = snapshot(dir, remote, opts, emit).await?;
    emit(Event::Planned {
        actions: actions
            .iter()
            .filter(|a| a.kind.is_visible())
            .cloned()
            .collect(),
    });

    let mut summary = Summary {
        dry_run: opts.dry_run,
        ..Default::default()
    };
    if opts.dry_run {
        for a in actions.iter().filter(|a| a.kind.is_visible()) {
            count(&mut summary, a);
        }
        emit(Event::Finished {
            summary: summary.clone(),
        });
        return Ok(summary);
    }

    let mut since_save = 0;
    let mut failed: BTreeSet<String> = BTreeSet::new();
    for action in actions {
        // After a failure, nothing at or below that path can be trusted this run.
        if state::under_any(&action.path, &failed) {
            if action.kind.is_visible() {
                summary.failed += 1;
                emit(Event::ActionFailed {
                    action,
                    error: "skipped because an earlier step failed".into(),
                });
            }
            continue;
        }
        lock.touch();
        let visible = action.kind.is_visible();
        if action.kind == ActionKind::Conflict {
            summary.conflicts.push(action.path.clone());
            emit(Event::ActionDone { action });
            continue;
        }
        if visible {
            emit(Event::ActionStarted {
                action: action.clone(),
            });
        }
        match execute(dir, remote, &mut state, &local, &remote_entries, &action).await {
            Ok(()) => {
                if visible {
                    count(&mut summary, &action);
                    emit(Event::ActionDone { action });
                }
            }
            Err(e) => {
                summary.failed += 1;
                failed.insert(action.path.clone());
                emit(Event::ActionFailed {
                    action,
                    error: e.to_string(),
                });
            }
        }
        since_save += 1;
        if since_save >= 25 {
            state.save(dir)?;
            since_save = 0;
        }
    }
    state.last_sync = Some(chrono::Utc::now());
    state.save(dir)?;
    emit(Event::Finished {
        summary: summary.clone(),
    });
    Ok(summary)
}

fn count(s: &mut Summary, a: &Action) {
    match a.kind {
        ActionKind::Upload => s.uploaded += 1,
        ActionKind::Update => s.updated += 1,
        ActionKind::Download => s.downloaded += 1,
        ActionKind::CreateRemoteFolder | ActionKind::CreateLocalFolder => s.folders_created += 1,
        ActionKind::TrashRemote => s.trashed_remote += 1,
        ActionKind::DeleteLocal => s.deleted_local += 1,
        ActionKind::SaveConflictCopy => s.conflict_copies += 1,
        ActionKind::Conflict => s.conflicts.push(a.path.clone()),
        _ => {}
    }
}

/// Guards every destructive step: the local item must still be what the plan saw,
/// and no parent may be a symlink leading out of the synced folder.
fn check_unchanged(dir: &Path, rel: &str, seen: Option<&LocalEntry>) -> Result<()> {
    let changed = || Error::Other(format!("{rel:?} changed during the sync; run it again"));
    let mut up = parent_of(rel);
    while !up.is_empty() {
        if let Ok(m) = fs::symlink_metadata(abs_path(dir, up)) {
            if !m.is_dir() {
                return Err(changed());
            }
        }
        up = parent_of(up);
    }
    let abs = abs_path(dir, rel);
    match (fs::symlink_metadata(&abs), seen) {
        (Err(e), _) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(&abs)(e)),
        (Err(_), None) => Ok(()),
        (Ok(m), Some(l)) if l.kind == Kind::Folder && m.is_dir() => Ok(()),
        (Ok(m), Some(l))
            if l.kind == Kind::File
                && m.is_file()
                && m.len() == l.size
                && local::mtime_ms(&m) == l.mtime_ms =>
        {
            Ok(())
        }
        _ => Err(changed()),
    }
}

fn parent_id(
    state: &SyncState,
    remotes: &BTreeMap<String, RemoteEntry>,
    rel: &str,
) -> Result<String> {
    let parent = parent_of(rel);
    if parent.is_empty() {
        return Ok(state.remote_root_id.clone());
    }
    if let Some(r) = remotes.get(parent).filter(|r| r.kind == Kind::Folder) {
        return Ok(r.id.clone());
    }
    state
        .files
        .get(parent)
        .filter(|e| e.kind == Kind::Folder)
        .map(|e| e.id.clone())
        .ok_or_else(|| Error::Other(format!("parent folder {parent:?} is not on Drive yet")))
}

fn local_meta(path: &Path) -> Result<(u64, i64)> {
    let m = fs::metadata(path).map_err(Error::io(path))?;
    Ok((m.len(), local::mtime_ms(&m)))
}

fn file_entry(r: &RemoteEntry, size: u64, mtime_ms: i64, local_md5: Option<String>) -> Entry {
    Entry {
        id: r.id.clone(),
        kind: r.kind,
        size,
        mtime_ms,
        md5: local_md5.or_else(|| r.md5.clone()),
        remote_md5: r.md5.clone(),
        remote_modified: r.modified.clone(),
    }
}

/// `report.pdf` → `report (conflict 2026-11-25 1432).pdf`
pub fn conflict_name(rel: &str) -> String {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H%M%S");
    let name = name_of(rel);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let file = format!("{stem} (conflict {stamp}){ext}");
    match parent_of(rel) {
        "" => file,
        p => format!("{p}/{file}"),
    }
}

async fn execute(
    dir: &Path,
    remote: &dyn Remote,
    state: &mut SyncState,
    local: &BTreeMap<String, LocalEntry>,
    remotes: &BTreeMap<String, RemoteEntry>,
    a: &Action,
) -> Result<()> {
    let rel = a.path.as_str();
    let abs = abs_path(dir, rel);
    let rid = || {
        a.remote_id
            .clone()
            .ok_or_else(|| Error::Other(format!("no Drive id for {rel}")))
    };
    if matches!(
        a.kind,
        ActionKind::CreateLocalFolder
            | ActionKind::Download
            | ActionKind::DeleteLocal
            | ActionKind::TrashRemote
            | ActionKind::SaveConflictCopy
    ) {
        check_unchanged(dir, rel, local.get(rel))?;
    }
    match a.kind {
        ActionKind::CreateRemoteFolder => {
            let e = remote
                .create_folder(name_of(rel), &parent_id(state, remotes, rel)?)
                .await?;
            state.files.insert(rel.into(), file_entry(&e, 0, 0, None));
        }
        ActionKind::Upload | ActionKind::Update => {
            // Capture size/mtime *before* uploading: an edit during the upload is
            // then detected as a new change next time.
            let (size, mtime) = local_meta(&abs)?;
            let e = if a.kind == ActionKind::Upload {
                remote
                    .upload(name_of(rel), &parent_id(state, remotes, rel)?, &abs)
                    .await?
            } else {
                remote.update(&rid()?, &abs).await?
            };
            // Prefer Drive's checksum of what was actually uploaded. The scan's hash
            // only describes the file if it is still the one the scan saw.
            let md5 = e.md5.clone().or_else(|| {
                local
                    .get(rel)
                    .filter(|l| l.size == size && l.mtime_ms == mtime)
                    .and_then(|l| l.md5.clone())
            });
            state
                .files
                .insert(rel.into(), file_entry(&e, size, mtime, md5));
        }
        ActionKind::TrashRemote => {
            remote.trash(&rid()?).await?;
            state.remove_tree(rel);
        }
        ActionKind::CreateLocalFolder => {
            fs::create_dir_all(&abs).map_err(Error::io(&abs))?;
            let e = remotes
                .get(rel)
                .ok_or_else(|| Error::Other(format!("{rel} vanished from Drive")))?;
            state.files.insert(rel.into(), file_entry(e, 0, 0, None));
        }
        ActionKind::Download => {
            if let Some(p) = abs.parent() {
                fs::create_dir_all(p).map_err(Error::io(p))?;
            }
            remote.download(&rid()?, &abs).await?;
            let (size, mtime) = local_meta(&abs)?;
            let e = remotes
                .get(rel)
                .ok_or_else(|| Error::Other(format!("{rel} vanished from Drive")))?;
            state
                .files
                .insert(rel.into(), file_entry(e, size, mtime, None));
        }
        ActionKind::SaveConflictCopy => {
            let dest = abs_path(dir, &conflict_name(rel));
            remote.download(&rid()?, &dest).await?;
        }
        ActionKind::DeleteLocal => {
            move_to_local_trash(dir, rel)?;
            state.remove_tree(rel);
        }
        ActionKind::Adopt | ActionKind::Refresh => {
            let r = remotes
                .get(rel)
                .ok_or_else(|| Error::Other(format!("{rel} vanished from Drive")))?;
            // Record what the scan saw, not the file as it is now: an edit made
            // since the scan then still shows up as a change on the next run.
            let entry = match local.get(rel) {
                Some(l) if l.kind == Kind::File && r.kind == Kind::File => {
                    file_entry(r, l.size, l.mtime_ms, l.md5.clone())
                }
                _ => file_entry(r, 0, 0, None),
            };
            state.files.insert(rel.into(), entry);
        }
        ActionKind::Forget => {
            state.files.remove(rel);
        }
        ActionKind::Conflict => {}
    }
    Ok(())
}

/// Deleted-on-Drive items are moved to `.gdrive-sync-trash/<timestamp>/…`, never erased.
fn move_to_local_trash(dir: &Path, rel: &str) -> Result<()> {
    let src = abs_path(dir, rel);
    if !src.exists() {
        return Ok(());
    }
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S").to_string();
    let dest = abs_path(&dir.join(TRASH_DIR).join(stamp), rel);
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(Error::io(p))?;
    }
    fs::rename(&src, &dest).map_err(Error::io(&src))
}

/// Downloads the Drive version of `rel` to `out` (used for "compare with Drive").
pub async fn fetch(dir: &Path, remote: &dyn Remote, rel: &str, out: &Path) -> Result<()> {
    let state = SyncState::load(dir)?;
    let tree = remote.list_tree(&state.remote_root_id).await?;
    let e = tree
        .entries
        .get(rel)
        .filter(|e| e.kind == Kind::File && !e.is_google_native())
        .ok_or_else(|| Error::Other(format!("{rel:?} is not a downloadable file in Drive")))?;
    remote.download(&e.id, out).await
}

/// Drive id of `rel` (or of the sync root when `rel` is empty), from the state file.
pub fn remote_id_of(dir: &Path, rel: &str) -> Result<(String, Kind)> {
    let state = SyncState::load(dir)?;
    if rel.is_empty() {
        return Ok((state.remote_root_id, Kind::Folder));
    }
    state
        .files
        .get(rel)
        .map(|e| (e.id.clone(), e.kind))
        .ok_or_else(|| Error::Other(format!("{rel:?} has not been synced yet")))
}

/// Walks up from `start` to the nearest directory containing `.gdrive-sync.json`.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    let start = start.canonicalize().ok()?;
    start
        .ancestors()
        .find(|d| SyncState::exists(d))
        .map(Path::to_path_buf)
}
