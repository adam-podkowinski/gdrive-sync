//! End-to-end engine tests against the in-memory Drive.

use gdrive_sync_core::engine::{self, InitOptions, SyncOptions};
use gdrive_sync_core::remote::memory::MemoryRemote;
use gdrive_sync_core::state::{SyncState, TRASH_DIR};
use gdrive_sync_core::{ConflictPolicy, Error, Event, Mode, Remote};
use std::fs;
use std::path::Path;

async fn setup() -> (tempfile::TempDir, MemoryRemote, String) {
    let tmp = tempfile::tempdir().unwrap();
    let remote = MemoryRemote::new();
    let st = engine::init(tmp.path(), &remote, InitOptions::default())
        .await
        .unwrap();
    (tmp, remote, st.remote_root_id)
}

async fn run(
    dir: &Path,
    remote: &MemoryRemote,
    opts: SyncOptions,
) -> gdrive_sync_core::Result<gdrive_sync_core::Summary> {
    let mut events = Vec::new();
    let mut sink = |e: Event| events.push(e);
    engine::sync(dir, remote, &opts, &mut sink).await
}

/// Ensures mtimes differ from the previous write on coarse-grained filesystems.
fn bump(path: &Path, content: &str) {
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(path, content).unwrap();
}

#[tokio::test]
async fn first_sync_uploads_and_second_is_noop() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::create_dir_all(d.join("notes/deep")).unwrap();
    fs::write(d.join("notes/deep/a.md"), "alpha").unwrap();
    fs::write(d.join("b.txt"), "beta").unwrap();
    fs::create_dir(d.join("node_modules")).unwrap();
    fs::write(d.join("node_modules/x.js"), "ignored").unwrap();

    let s = run(d, &remote, SyncOptions::default()).await.unwrap();
    assert_eq!((s.uploaded, s.folders_created), (2, 2));
    assert_eq!(
        remote.content_at(&root, "notes/deep/a.md").unwrap(),
        b"alpha"
    );
    assert!(remote.content_at(&root, "node_modules").is_none());

    let s = run(d, &remote, SyncOptions::default()).await.unwrap();
    assert_eq!(s.changes(), 0, "{s:?}");
}

#[tokio::test]
async fn two_way_changes_and_deletes() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::write(d.join("local.txt"), "1").unwrap();
    fs::write(d.join("gone.txt"), "x").unwrap();
    fs::write(d.join("remote-del.txt"), "y").unwrap();
    run(d, &remote, SyncOptions::default()).await.unwrap();

    bump(&d.join("local.txt"), "2");
    fs::remove_file(d.join("gone.txt")).unwrap();
    remote.put(&root, "from-drive/new.txt", b"hello");
    remote.trash_path(&root, "remote-del.txt");

    let s = run(d, &remote, SyncOptions::default()).await.unwrap();
    assert_eq!(
        (s.updated, s.downloaded, s.trashed_remote, s.deleted_local),
        (1, 1, 1, 1),
        "{s:?}"
    );
    assert_eq!(remote.content_at(&root, "local.txt").unwrap(), b"2");
    assert!(remote.content_at(&root, "gone.txt").is_none());
    assert_eq!(
        fs::read_to_string(d.join("from-drive/new.txt")).unwrap(),
        "hello"
    );
    assert!(!d.join("remote-del.txt").exists());
    // Remote deletions are recoverable locally.
    let trash = fs::read_dir(d.join(TRASH_DIR))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read_to_string(trash.join("remote-del.txt")).unwrap(),
        "y"
    );

    assert_eq!(
        run(d, &remote, SyncOptions::default())
            .await
            .unwrap()
            .changes(),
        0
    );
}

#[tokio::test]
async fn conflicts_are_reported_then_resolved() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::write(d.join("doc.txt"), "base").unwrap();
    run(d, &remote, SyncOptions::default()).await.unwrap();

    bump(&d.join("doc.txt"), "mine");
    remote.put(&root, "doc.txt", b"theirs");

    let s = run(d, &remote, SyncOptions::default()).await.unwrap();
    assert_eq!(s.conflicts, vec!["doc.txt"]);
    assert_eq!(fs::read_to_string(d.join("doc.txt")).unwrap(), "mine");
    assert_eq!(remote.content_at(&root, "doc.txt").unwrap(), b"theirs");

    let s = run(
        d,
        &remote,
        SyncOptions {
            conflict: ConflictPolicy::Both,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!((s.conflict_copies, s.updated), (1, 1));
    assert_eq!(remote.content_at(&root, "doc.txt").unwrap(), b"mine");
    let copy = fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|n| n.starts_with("doc (conflict "))
        .expect("conflict copy saved");
    assert!(copy.ends_with(".txt"));
    assert_eq!(fs::read_to_string(d.join(&copy)).unwrap(), "theirs");

    // The copy is a new local file and gets uploaded next time; then all is quiet.
    let s = run(d, &remote, SyncOptions::default()).await.unwrap();
    assert_eq!(s.uploaded, 1);
    assert_eq!(
        run(d, &remote, SyncOptions::default())
            .await
            .unwrap()
            .changes(),
        0
    );
}

#[tokio::test]
async fn dry_run_and_push_mode_change_nothing_unexpected() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::write(d.join("a.txt"), "a").unwrap();
    let s = run(
        d,
        &remote,
        SyncOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(s.uploaded, 1);
    assert!(remote.content_at(&root, "a.txt").is_none());
    assert!(SyncState::load(d).unwrap().files.is_empty());

    remote.put(&root, "r.txt", b"r");
    let s = run(
        d,
        &remote,
        SyncOptions {
            mode: Mode::Push,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!((s.uploaded, s.downloaded), (1, 0));
    assert!(!d.join("r.txt").exists());

    let pending = engine::status(d, &remote, &SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].path, "r.txt");
}

#[tokio::test]
async fn mass_delete_guard_and_missing_root() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    for i in 0..12 {
        fs::write(d.join(format!("f{i}")), "x").unwrap();
    }
    run(d, &remote, SyncOptions::default()).await.unwrap();
    for i in 0..12 {
        fs::remove_file(d.join(format!("f{i}"))).unwrap();
    }
    assert!(matches!(
        run(d, &remote, SyncOptions::default()).await,
        Err(Error::MassDelete {
            count: 12,
            total: 12
        })
    ));
    let s = run(
        d,
        &remote,
        SyncOptions {
            allow_mass_delete: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(s.trashed_remote, 12);

    remote.trash(&root).await.unwrap();
    assert!(matches!(
        run(d, &remote, SyncOptions::default()).await,
        Err(Error::RemoteRootMissing)
    ));
}

#[tokio::test]
async fn lock_prevents_concurrent_runs_and_fetch_works() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::write(d.join(".gdrive-sync.lock"), "123").unwrap();
    assert!(matches!(
        run(d, &remote, SyncOptions::default()).await,
        Err(Error::Locked(_))
    ));
    fs::remove_file(d.join(".gdrive-sync.lock")).unwrap();

    remote.put(&root, "x/y.txt", b"remote body");
    let out = d.join("fetched");
    engine::fetch(d, &remote, "x/y.txt", &out).await.unwrap();
    assert_eq!(fs::read(&out).unwrap(), b"remote body");

    let _ = remote.whoami().await;
}

#[tokio::test]
async fn init_is_idempotent_and_reuses_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = MemoryRemote::new();
    let a = engine::init(tmp.path(), &remote, InitOptions::default())
        .await
        .unwrap();
    let b = engine::init(
        tmp.path(),
        &remote,
        InitOptions {
            force: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        a.remote_root_id, b.remote_root_id,
        "existing GDrive Sync/<name> folder is reused"
    );
    assert_eq!(
        engine::find_root(&tmp.path().join(".")).unwrap(),
        tmp.path().canonicalize().unwrap()
    );
}
