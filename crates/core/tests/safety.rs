//! Regression tests: nothing unplanned may be deleted or overwritten.

use gdrive_sync_core::engine::{self, InitOptions, SyncOptions};
use gdrive_sync_core::remote::memory::MemoryRemote;
use gdrive_sync_core::{ConflictPolicy, Error, Event, Mode, Remote, Result, Summary};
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

async fn run(dir: &Path, remote: &MemoryRemote, opts: SyncOptions) -> Result<Summary> {
    engine::sync(dir, remote, &opts, &mut |_| {}).await
}

#[tokio::test]
async fn drive_folder_delete_spares_unplanned_items() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::create_dir(d.join("d")).unwrap();
    fs::write(d.join("d/a"), "a").unwrap();
    fs::write(d.join("d/b"), "b").unwrap();
    run(d, &remote, SyncOptions::default()).await.unwrap();
    remote.put(&root, "d/node_modules/x", b"ignored");
    let doc = remote.put(&root, "d/doc", b"");
    remote.nodes.lock().unwrap().get_mut(&doc).unwrap().mime =
        Some("application/vnd.google-apps.document".into());

    fs::remove_dir_all(d.join("d")).unwrap();
    let only = SyncOptions {
        only: vec!["d/a".into()],
        ..Default::default()
    };
    run(d, &remote, only).await.unwrap();
    assert!(remote.content_at(&root, "d/a").is_none());
    assert!(remote.content_at(&root, "d/b").is_some());

    for mode in [Mode::Push, Mode::Sync] {
        let o = SyncOptions {
            mode,
            ..Default::default()
        };
        run(d, &remote, o).await.unwrap();
        assert!(remote.content_at(&root, "d/node_modules/x").is_some());
        assert!(remote.content_at(&root, "d/doc").is_some());
    }
}

#[tokio::test]
async fn local_ignored_files_survive_drive_folder_delete() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::create_dir_all(d.join("d/.git")).unwrap();
    fs::write(d.join("d/.git/HEAD"), "x").unwrap();
    fs::write(d.join("d/a"), "a").unwrap();
    run(d, &remote, SyncOptions::default()).await.unwrap();
    let id = engine::remote_id_of(d, "d").unwrap().0;
    remote.trash(&id).await.unwrap();
    run(d, &remote, SyncOptions::default()).await.unwrap();
    assert!(d.join("d/.git/HEAD").exists());
    assert!(!d.join("d/a").exists());
    fs::write(d.join("d/new"), "n").unwrap();
    run(d, &remote, SyncOptions::default()).await.unwrap();
    assert!(remote.content_at(&root, "d/new").is_some());
}

#[tokio::test]
async fn mass_delete_guard_counts_folder_contents() {
    let (tmp, remote, _) = setup().await;
    let d = tmp.path();
    fs::create_dir(d.join("d")).unwrap();
    for i in 0..20 {
        fs::write(d.join(format!("d/{i}")), "x").unwrap();
    }
    run(d, &remote, SyncOptions::default()).await.unwrap();
    fs::remove_dir_all(d.join("d")).unwrap();
    let r = run(d, &remote, SyncOptions::default()).await;
    assert!(
        matches!(r, Err(Error::MassDelete { count: 21, .. })),
        "{r:?}"
    );
}

#[tokio::test]
async fn edit_made_during_the_sync_is_not_overwritten() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path().to_path_buf();
    fs::write(d.join("f"), "base").unwrap();
    run(&d, &remote, SyncOptions::default()).await.unwrap();
    remote.put(&root, "f", b"from drive");
    let mut sink = |e: Event| {
        if matches!(e, Event::Planned { .. }) {
            fs::write(d.join("f"), "late edit").unwrap();
        }
    };
    let s = engine::sync(&d, &remote, &SyncOptions::default(), &mut sink)
        .await
        .unwrap();
    assert_eq!(s.failed, 1);
    assert_eq!(fs::read_to_string(d.join("f")).unwrap(), "late edit");
}

#[cfg(unix)]
#[tokio::test]
async fn never_writes_through_symlinks() {
    let (tmp, remote, root) = setup().await;
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("link")).unwrap();
    remote.put(&root, "link/evil", b"x");
    run(tmp.path(), &remote, SyncOptions::default())
        .await
        .unwrap();
    assert!(!outside.path().join("evil").exists());
}

#[tokio::test]
async fn type_change_is_a_conflict_and_pull_both_makes_no_copies() {
    let (tmp, remote, root) = setup().await;
    let d = tmp.path();
    fs::write(d.join("x"), "file").unwrap();
    remote.put(&root, "x/inside", b"y");
    for conflict in [
        ConflictPolicy::Skip,
        ConflictPolicy::Local,
        ConflictPolicy::Remote,
    ] {
        let o = SyncOptions {
            conflict,
            ..Default::default()
        };
        let s = run(d, &remote, o).await.unwrap();
        assert_eq!((s.changes(), s.conflicts.len()), (0, 1));
    }
    fs::write(d.join("f"), "1").unwrap();
    remote.put(&root, "f", b"2");
    let o = SyncOptions {
        mode: Mode::Pull,
        conflict: ConflictPolicy::Both,
        ..Default::default()
    };
    assert_eq!(run(d, &remote, o).await.unwrap().conflict_copies, 0);
}
