//! Three-way planning: compare local, last-synced base and remote for every
//! path and decide what to do. Pure function — no I/O — so it is fully tested.

use crate::local::LocalEntry;
use crate::remote::RemoteEntry;
use crate::state::{is_under, under_any, Entry, Kind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Local → Drive only.
    Push,
    /// Drive → local only.
    Pull,
    /// Both directions.
    #[default]
    Sync,
}

/// What to do when a path changed on both sides since the last sync.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    /// Leave both sides untouched and report the conflict.
    #[default]
    Skip,
    /// Overwrite Drive with the local version.
    Local,
    /// Overwrite the local file with the Drive version.
    Remote,
    /// Keep local as-is, save the Drive version next to it as "name (conflict …).ext".
    Both,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    CreateRemoteFolder,
    Upload,
    Update,
    TrashRemote,
    CreateLocalFolder,
    Download,
    /// Moves the local item into `.gdrive-sync-trash/` (recoverable).
    DeleteLocal,
    /// Downloads the remote version beside the local one (conflict "both").
    SaveConflictCopy,
    /// Both sides already identical: just record them as synced.
    Adopt,
    /// Gone on both sides: drop from the state.
    Forget,
    /// Content unchanged but mtime moved: refresh the state silently.
    Refresh,
    /// Changed on both sides and left alone (policy `skip`).
    Conflict,
}

impl ActionKind {
    /// Actions that touch files (shown to users and counted as "pending").
    pub fn is_visible(self) -> bool {
        !matches!(
            self,
            ActionKind::Adopt | ActionKind::Forget | ActionKind::Refresh
        )
    }

    pub fn is_delete(self) -> bool {
        matches!(self, ActionKind::TrashRemote | ActionKind::DeleteLocal)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub kind: ActionKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Action {
    fn new(kind: ActionKind, path: &str, remote_id: Option<&str>) -> Self {
        Self {
            kind,
            path: path.to_string(),
            remote_id: remote_id.map(str::to_string),
            detail: None,
        }
    }
    fn with_detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Absent,
    New,
    Unchanged,
    Changed,
    Deleted,
}

#[derive(Clone, Debug)]
pub struct PlanOptions {
    pub mode: Mode,
    pub conflict: ConflictPolicy,
    /// Propagate deletions (local delete → Drive trash, Drive delete → local trash dir).
    pub deletes: bool,
    /// Restrict the plan to these paths (and their descendants). Empty = everything.
    pub only: Vec<String>,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            mode: Mode::Sync,
            conflict: ConflictPolicy::Skip,
            deletes: true,
            only: vec![],
        }
    }
}

fn local_change(l: Option<&LocalEntry>, b: Option<&Entry>) -> Change {
    match (l, b) {
        (None, None) => Change::Absent,
        (Some(_), None) => Change::New,
        (None, Some(_)) => Change::Deleted,
        (Some(l), Some(b)) => {
            if l.kind != b.kind {
                Change::Changed
            } else if l.kind == Kind::Folder
                || (l.size == b.size && l.mtime_ms == b.mtime_ms && b.md5.is_some())
                || (l.md5.is_some() && l.md5 == b.md5)
            {
                Change::Unchanged
            } else {
                Change::Changed
            }
        }
    }
}

fn remote_change(r: Option<&RemoteEntry>, b: Option<&Entry>) -> Change {
    match (r, b) {
        (None, None) => Change::Absent,
        (Some(_), None) => Change::New,
        (None, Some(_)) => Change::Deleted,
        (Some(r), Some(b)) => {
            if r.id != b.id || r.kind != b.kind {
                Change::Changed
            } else if r.kind == Kind::Folder {
                Change::Unchanged
            } else if let (Some(rm), Some(bm)) = (&r.md5, &b.remote_md5) {
                if rm == bm {
                    Change::Unchanged
                } else {
                    Change::Changed
                }
            } else if b.remote_md5.is_none() && b.remote_modified.is_none() {
                // Migrated from 0.1 (no fingerprint recorded): compare contents
                // and report a conflict if they differ.
                Change::Changed
            } else if r.modified.is_some() && r.modified == b.remote_modified {
                Change::Unchanged
            } else {
                Change::Changed
            }
        }
    }
}

fn same_content(l: &LocalEntry, r: &RemoteEntry) -> bool {
    match (l.kind, r.kind) {
        (Kind::Folder, Kind::Folder) => true,
        (Kind::File, Kind::File) => l.md5.is_some() && l.md5 == r.md5,
        _ => false,
    }
}

/// Local is unchanged since the last sync and Drive holds the same content under
/// a new id (e.g. the file or folder was re-created in Drive).
fn replaced_with_same(l: &LocalEntry, b: Option<&Entry>, r: &RemoteEntry) -> bool {
    match (l.kind, r.kind) {
        (Kind::Folder, Kind::Folder) => true,
        (Kind::File, Kind::File) => {
            r.md5.is_some() && (r.md5 == l.md5 || r.md5 == b.and_then(|b| b.md5.clone()))
        }
        _ => false,
    }
}

/// Paths for which the engine must compute the local MD5 before planning:
/// files whose size/mtime moved, and new files that also exist remotely.
pub fn needs_hash(
    local: &BTreeMap<String, LocalEntry>,
    base: &BTreeMap<String, Entry>,
    remote: &BTreeMap<String, RemoteEntry>,
) -> Vec<String> {
    local
        .iter()
        .filter(|(_, l)| l.kind == Kind::File && l.md5.is_none())
        .filter(|(p, l)| match base.get(*p) {
            Some(b) => {
                !(b.kind == Kind::File
                    && b.size == l.size
                    && b.mtime_ms == l.mtime_ms
                    && b.md5.is_some())
            }
            None => remote.contains_key(*p),
        })
        .map(|(p, _)| p.clone())
        .collect()
}

pub fn plan(
    local: &BTreeMap<String, LocalEntry>,
    base: &BTreeMap<String, Entry>,
    remote: &BTreeMap<String, RemoteEntry>,
    remote_all: &BTreeSet<String>,
    on_disk: &BTreeSet<String>,
    opts: &PlanOptions,
) -> Vec<Action> {
    use ActionKind as A;
    use Change::*;

    let paths: BTreeSet<&String> = local
        .keys()
        .chain(base.keys())
        .chain(remote.keys())
        .collect();
    let push = opts.mode != Mode::Pull;
    let pull = opts.mode != Mode::Push;
    let mut out = Vec::new();
    // Folders whose subtree is left alone (a file on one side, a folder on the other).
    let mut blocked: BTreeSet<String> = BTreeSet::new();

    for p in paths {
        if under_any(p, &blocked) {
            continue;
        }
        if !opts.only.is_empty() && !opts.only.iter().any(|o| is_under(p, o) || is_under(o, p)) {
            continue;
        }
        let (l, b, r) = (local.get(p), base.get(p), remote.get(p));
        let (lc, rc) = (local_change(l, b), remote_change(r, b));
        let rid = r.map(|r| r.id.as_str());

        // Local → remote write (create, overwrite, or replace on kind change).
        let upload = |out: &mut Vec<Action>| {
            let l = l.expect("local exists");
            match (l.kind, r) {
                (Kind::File, Some(r)) if r.kind == Kind::File => {
                    out.push(Action::new(A::Update, p, Some(&r.id)))
                }
                (Kind::Folder, Some(r)) if r.kind == Kind::Folder => {
                    out.push(Action::new(A::Adopt, p, Some(&r.id)))
                }
                (kind, _) => out.push(Action::new(
                    if kind == Kind::Folder {
                        A::CreateRemoteFolder
                    } else {
                        A::Upload
                    },
                    p,
                    None,
                )),
            }
        };
        // Remote → local write.
        let download = |out: &mut Vec<Action>| {
            let r = r.expect("remote exists");
            out.push(Action::new(
                if r.kind == Kind::Folder {
                    A::CreateLocalFolder
                } else {
                    A::Download
                },
                p,
                Some(&r.id),
            ));
        };
        let conflict = |out: &mut Vec<Action>| match opts.conflict {
            ConflictPolicy::Local if push => upload(out),
            ConflictPolicy::Remote if pull => download(out),
            // Pull cannot settle a "both": it would save another copy every run.
            ConflictPolicy::Both
                if push
                    && l.is_some_and(|l| l.kind == Kind::File)
                    && r.is_some_and(|r| r.kind == Kind::File) =>
            {
                out.push(Action::new(A::SaveConflictCopy, p, rid));
                upload(out);
            }
            _ => out.push(
                Action::new(A::Conflict, p, rid)
                    .with_detail("changed both locally and in Drive since the last sync"),
            ),
        };

        // A file on one side, a folder on the other: never replace trees automatically.
        if l.zip(r).is_some_and(|(l, r)| l.kind != r.kind) {
            out.push(
                Action::new(A::Conflict, p, rid)
                    .with_detail("a file on one side and a folder on the other; rename one"),
            );
            blocked.insert(p.clone());
            continue;
        }

        match (lc, rc) {
            (Absent, Absent) | (Unchanged, Unchanged) => {
                if let (Some(l), Some(b)) = (l, b) {
                    if l.kind == Kind::File
                        && (l.mtime_ms != b.mtime_ms || l.size != b.size || b.md5.is_none())
                    {
                        out.push(Action::new(A::Refresh, p, rid));
                    }
                }
            }
            (New | Changed, Absent | Unchanged) => {
                if push {
                    upload(&mut out)
                }
            }
            (Unchanged, Changed) if l.zip(r).is_some_and(|(l, r)| replaced_with_same(l, b, r)) => {
                out.push(Action::new(A::Adopt, p, rid));
            }
            (Absent | Unchanged, New | Changed) => {
                if pull {
                    download(&mut out)
                }
            }
            (Deleted, Unchanged) => {
                if push && opts.deletes {
                    out.push(Action::new(A::TrashRemote, p, rid));
                }
            }
            (Unchanged, Deleted) => {
                if pull && opts.deletes {
                    out.push(Action::new(A::DeleteLocal, p, None));
                } else if push && !pull {
                    // Push treats local as the truth: re-create what Drive lost.
                    upload(&mut out)
                }
            }
            (Deleted, Deleted) | (Deleted, Absent) | (Absent, Deleted) => {
                out.push(Action::new(A::Forget, p, None))
            }
            // An edit beats a deletion on the other side: nothing is lost.
            (Deleted, New | Changed) => {
                if pull {
                    download(&mut out)
                }
            }
            (New | Changed, Deleted) => {
                if push {
                    upload(&mut out)
                }
            }
            (New | Changed, New | Changed) => {
                if same_content(l.unwrap(), r.unwrap()) {
                    out.push(Action::new(A::Adopt, p, rid));
                } else {
                    conflict(&mut out)
                }
            }
            (Absent, _) | (_, Absent) => unreachable!("absent on one side implies no base"),
        }
    }

    if !opts.only.is_empty() {
        // Ancestors of a selected path are only touched to make it reachable. A
        // conflict on an ancestor is kept: it is why the selection is skipped.
        out.retain(|a| {
            opts.only.iter().any(|o| is_under(&a.path, o))
                || matches!(
                    a.kind,
                    A::CreateRemoteFolder | A::CreateLocalFolder | A::Adopt | A::Conflict
                )
        });
    }
    prune_deletes(out, remote_all, on_disk, opts)
}

/// Marks a deletion that is carried out by deleting its parent folder.
pub const WITH_PARENT: &str = "deleted together with its parent folder";

/// A folder may only be deleted if *everything* in it is planned for deletion.
/// `remote`/`on_disk` must include ignored and unsyncable items. Otherwise the
/// folder is re-created on the side that lost it (when the mode allows).
fn prune_deletes(
    actions: Vec<Action>,
    remote: &BTreeSet<String>,
    on_disk: &BTreeSet<String>,
    opts: &PlanOptions,
) -> Vec<Action> {
    let planned: BTreeSet<(bool, String)> = actions
        .iter()
        .filter(|a| a.kind.is_delete())
        .map(|a| (a.kind == ActionKind::TrashRemote, a.path.clone()))
        .collect();
    let deletable = |is_remote: bool, path: &str| {
        let existing = if is_remote { remote } else { on_disk };
        let prefix = format!("{path}/");
        existing
            .range(prefix.clone()..)
            .take_while(|p| p.starts_with(&prefix))
            .all(|p| planned.contains(&(is_remote, p.clone())))
    };
    let mut deleted: BTreeSet<(bool, String)> = BTreeSet::new();
    let mut out = Vec::new();
    // Actions are sorted by path, so parents come before their children.
    for mut a in actions {
        if !a.kind.is_delete() {
            out.push(a);
            continue;
        }
        let is_remote = a.kind == ActionKind::TrashRemote;
        let mut up = crate::state::parent_of(&a.path);
        let mut covered = false;
        while !up.is_empty() {
            covered |= deleted.contains(&(is_remote, up.to_string()));
            up = crate::state::parent_of(up);
        }
        if covered {
            a.kind = ActionKind::Forget;
            a.detail = Some(WITH_PARENT.into());
        } else if deletable(is_remote, &a.path) {
            deleted.insert((is_remote, a.path.clone()));
        } else if is_remote && opts.mode != Mode::Push {
            a.kind = ActionKind::CreateLocalFolder;
        } else if !is_remote && opts.mode != Mode::Pull {
            a.kind = ActionKind::CreateRemoteFolder;
        } else {
            continue;
        }
        out.push(a);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ActionKind::*;

    fn lf(content: &str) -> LocalEntry {
        LocalEntry {
            kind: Kind::File,
            size: content.len() as u64,
            mtime_ms: stamp(content),
            md5: Some(format!("md5:{content}")),
        }
    }
    /// Fake mtime that differs whenever the content differs.
    fn stamp(content: &str) -> i64 {
        content.bytes().map(i64::from).sum::<i64>() * 31 + content.len() as i64
    }
    fn ld() -> LocalEntry {
        LocalEntry {
            kind: Kind::Folder,
            size: 0,
            mtime_ms: 0,
            md5: None,
        }
    }
    fn rf(id: &str, content: &str) -> RemoteEntry {
        RemoteEntry {
            id: id.into(),
            kind: Kind::File,
            size: None,
            md5: Some(format!("md5:{content}")),
            modified: None,
            mime: None,
        }
    }
    fn rd(id: &str) -> RemoteEntry {
        RemoteEntry {
            id: id.into(),
            kind: Kind::Folder,
            size: None,
            md5: None,
            modified: None,
            mime: None,
        }
    }
    fn bf(id: &str, content: &str) -> Entry {
        Entry {
            id: id.into(),
            kind: Kind::File,
            size: content.len() as u64,
            mtime_ms: stamp(content),
            md5: Some(format!("md5:{content}")),
            remote_md5: Some(format!("md5:{content}")),
            remote_modified: None,
        }
    }
    fn bd(id: &str) -> Entry {
        Entry {
            id: id.into(),
            kind: Kind::Folder,
            size: 0,
            mtime_ms: 0,
            md5: None,
            remote_md5: None,
            remote_modified: None,
        }
    }
    fn m<V: Clone>(items: &[(&str, V)]) -> BTreeMap<String, V> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }
    fn kinds(actions: &[Action]) -> Vec<(ActionKind, &str)> {
        actions.iter().map(|a| (a.kind, a.path.as_str())).collect()
    }
    fn run(
        l: &[(&str, LocalEntry)],
        b: &[(&str, Entry)],
        r: &[(&str, RemoteEntry)],
        opts: PlanOptions,
    ) -> Vec<Action> {
        let (l, b, r) = (m(l), m(b), m(r));
        let remote_all = r.keys().cloned().collect();
        let on_disk = l.keys().cloned().collect();
        plan(&l, &b, &r, &remote_all, &on_disk, &opts)
    }

    #[test]
    fn fresh_upload_creates_folders_before_files() {
        let a = run(
            &[("d", ld()), ("d/x", lf("x")), ("y", lf("y"))],
            &[],
            &[],
            PlanOptions::default(),
        );
        assert_eq!(
            kinds(&a),
            vec![(CreateRemoteFolder, "d"), (Upload, "d/x"), (Upload, "y")]
        );
    }

    #[test]
    fn unchanged_is_noop_and_edits_go_the_right_way() {
        let b = [("a", bf("1", "a")), ("b", bf("2", "b"))];
        let a = run(
            &[("a", lf("a2")), ("b", lf("b"))],
            &b,
            &[("a", rf("1", "a")), ("b", rf("2", "b2"))],
            PlanOptions::default(),
        );
        assert_eq!(kinds(&a), vec![(Update, "a"), (Download, "b")]);
    }

    #[test]
    fn push_and_pull_are_one_directional() {
        let b = [("a", bf("1", "a")), ("b", bf("2", "b"))];
        let l = [("a", lf("a2")), ("b", lf("b"))];
        let r = [("a", rf("1", "a")), ("b", rf("2", "b2"))];
        let push = run(
            &l,
            &b,
            &r,
            PlanOptions {
                mode: Mode::Push,
                ..Default::default()
            },
        );
        assert_eq!(kinds(&push), vec![(Update, "a")]);
        let pull = run(
            &l,
            &b,
            &r,
            PlanOptions {
                mode: Mode::Pull,
                ..Default::default()
            },
        );
        assert_eq!(kinds(&pull), vec![(Download, "b")]);
    }

    #[test]
    fn deletions_propagate_unless_disabled() {
        let b = [("a", bf("1", "a")), ("b", bf("2", "b"))];
        let a = run(
            &[("b", lf("b"))],
            &b,
            &[("a", rf("1", "a"))],
            PlanOptions::default(),
        );
        assert_eq!(kinds(&a), vec![(TrashRemote, "a"), (DeleteLocal, "b")]);
        let a = run(
            &[("b", lf("b"))],
            &b,
            &[("a", rf("1", "a"))],
            PlanOptions {
                deletes: false,
                ..Default::default()
            },
        );
        assert!(a.is_empty());
    }

    #[test]
    fn edit_wins_over_delete() {
        let b = [("a", bf("1", "a"))];
        assert_eq!(
            kinds(&run(&[("a", lf("a2"))], &b, &[], PlanOptions::default())),
            vec![(Upload, "a")]
        );
        assert_eq!(
            kinds(&run(
                &[],
                &b,
                &[("a", rf("1", "a2"))],
                PlanOptions::default()
            )),
            vec![(Download, "a")]
        );
    }

    #[test]
    fn conflicts_follow_policy() {
        let b = [("a", bf("1", "a"))];
        let l = [("a", lf("L"))];
        let r = [("a", rf("1", "R"))];
        let with = |c| {
            run(
                &l,
                &b,
                &r,
                PlanOptions {
                    conflict: c,
                    ..Default::default()
                },
            )
        };
        assert_eq!(kinds(&with(ConflictPolicy::Skip)), vec![(Conflict, "a")]);
        assert_eq!(kinds(&with(ConflictPolicy::Local)), vec![(Update, "a")]);
        assert_eq!(kinds(&with(ConflictPolicy::Remote)), vec![(Download, "a")]);
        assert_eq!(
            kinds(&with(ConflictPolicy::Both)),
            vec![(SaveConflictCopy, "a"), (Update, "a")]
        );
    }

    #[test]
    fn identical_new_files_are_adopted_not_transferred() {
        let a = run(
            &[("a", lf("same"))],
            &[],
            &[("a", rf("9", "same"))],
            PlanOptions::default(),
        );
        assert_eq!(kinds(&a), vec![(Adopt, "a")]);
    }

    #[test]
    fn folder_delete_covers_children_but_not_kept_ones() {
        let b = [("d", bd("D")), ("d/x", bf("X", "x")), ("d/y", bf("Y", "y"))];
        let r = [("d", rd("D")), ("d/x", rf("X", "x")), ("d/y", rf("Y", "y"))];
        let a = run(&[], &b, &r, PlanOptions::default());
        assert_eq!(
            kinds(&a),
            vec![(TrashRemote, "d"), (Forget, "d/x"), (Forget, "d/y")]
        );
        // Remote edited d/y meanwhile: d must survive, d/y is downloaded.
        let r2 = [
            ("d", rd("D")),
            ("d/x", rf("X", "x")),
            ("d/y", rf("Y", "y2")),
        ];
        let a = run(&[], &b, &r2, PlanOptions::default());
        assert_eq!(
            kinds(&a),
            vec![
                (CreateLocalFolder, "d"),
                (TrashRemote, "d/x"),
                (Download, "d/y")
            ]
        );
    }

    #[test]
    fn only_filter_limits_scope() {
        let a = run(
            &[("a", lf("a")), ("d", ld()), ("d/x", lf("x"))],
            &[],
            &[],
            PlanOptions {
                only: vec!["d/x".into()],
                ..Default::default()
            },
        );
        assert_eq!(kinds(&a), vec![(CreateRemoteFolder, "d"), (Upload, "d/x")]);
    }

    #[test]
    fn legacy_entries_are_compared_by_content() {
        let mut legacy = bf("1", "a");
        legacy.md5 = None;
        legacy.remote_md5 = None;
        let a = run(
            &[("a", lf("a"))],
            &[("a", legacy)],
            &[("a", rf("1", "a"))],
            PlanOptions::default(),
        );
        assert_eq!(kinds(&a), vec![(Adopt, "a")]);
    }

    #[test]
    fn replaced_on_drive_with_same_content_is_adopted() {
        let a = run(
            &[("a", lf("a"))],
            &[("a", bf("1", "a"))],
            &[("a", rf("2", "a"))],
            PlanOptions::default(),
        );
        assert_eq!(kinds(&a), vec![(Adopt, "a")]);
    }

    #[test]
    fn kind_conflict_blocks_children_after_a_sibling_conflict() {
        // "a b" sorts between "a" and "a/x".
        let a = run(
            &[("a", lf("a")), ("a b", lf("ab"))],
            &[],
            &[("a", rd("A")), ("a b", rd("AB")), ("a/x", rf("X", "x"))],
            PlanOptions::default(),
        );
        assert_eq!(kinds(&a), vec![(Conflict, "a"), (Conflict, "a b")]);
    }

    #[test]
    fn only_keeps_the_conflict_that_blocks_the_selection() {
        let a = run(
            &[("d", lf("d"))],
            &[],
            &[("d", rd("D")), ("d/x", rf("X", "x"))],
            PlanOptions {
                only: vec!["d/x".into()],
                ..Default::default()
            },
        );
        assert_eq!(kinds(&a), vec![(Conflict, "d")]);
    }

    #[test]
    fn needs_hash_only_for_suspicious_files() {
        let mut touched = lf("a");
        touched.md5 = None;
        touched.mtime_ms = 99;
        let mut same = lf("b");
        same.md5 = None;
        let mut fresh_clash = lf("c");
        fresh_clash.md5 = None;
        let l = m(&[("a", touched), ("b", same), ("c", fresh_clash)]);
        let b = m(&[("a", bf("1", "a")), ("b", bf("2", "b"))]);
        let r = m(&[("c", rf("3", "c"))]);
        assert_eq!(needs_hash(&l, &b, &r), vec!["a", "c"]);
    }
}
