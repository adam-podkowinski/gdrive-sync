#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gdrive_sync_core::auth::{self, LoginOptions};
use gdrive_sync_core::config::ClientCredentials;
use gdrive_sync_core::drive::DriveRemote;
use gdrive_sync_core::engine::{self, InitOptions, SyncOptions};
use gdrive_sync_core::remote::folder_url;
use gdrive_sync_core::state::SyncState;
use gdrive_sync_core::{Action, ConflictPolicy, Event, Mode, Remote, Summary};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{Manager, State, Window};
use tokio::sync::Mutex;

#[derive(Default)]
struct App {
    remote: Mutex<Option<Arc<DriveRemote>>>,
}

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

async fn remote(app: &State<'_, App>) -> CmdResult<Arc<DriveRemote>> {
    app.remote
        .lock()
        .await
        .clone()
        .ok_or_else(|| "Not signed in.".to_string())
}

#[tauri::command]
async fn sign_in(
    client_id: Option<String>,
    client_secret: Option<String>,
    client_secret_file: Option<String>,
    window: Window,
    app: State<'_, App>,
) -> CmdResult<String> {
    let credentials = match client_secret_file.filter(|f| !f.is_empty()) {
        Some(f) => Some(ClientCredentials::import_secret_file(&PathBuf::from(f)).map_err(err)?),
        None => ClientCredentials::new(client_id.unwrap_or_default(), client_secret.unwrap_or_default()),
    };
    let w = window.clone();
    let opts = LoginOptions {
        credentials,
        open_browser: true,
        on_url: Arc::new(move |url: &str| {
            let _ = w.emit("auth-url", url.to_string());
        }),
    };
    let r = auth::login(opts).await.map_err(err)?;
    let who = r.whoami().await.map_err(err)?;
    *app.remote.lock().await = Some(Arc::new(r));
    Ok(who)
}

/// Signs in silently from cached tokens, if any.
#[tauri::command]
async fn check_cache(app: State<'_, App>) -> CmdResult<String> {
    let r = auth::connect_cached(LoginOptions::default()).await.map_err(err)?;
    let who = r.whoami().await.map_err(err)?;
    *app.remote.lock().await = Some(Arc::new(r));
    Ok(who)
}

#[tauri::command]
async fn sign_out(app: State<'_, App>) -> CmdResult<()> {
    *app.remote.lock().await = None;
    auth::logout().map_err(err)
}

#[derive(Serialize)]
struct FolderInfo {
    linked: bool,
    url: Option<String>,
    last_sync: Option<String>,
    pending: Vec<Action>,
}

#[tauri::command]
async fn folder_info(path: String, app: State<'_, App>) -> CmdResult<FolderInfo> {
    let dir = PathBuf::from(&path);
    if !SyncState::exists(&dir) {
        return Ok(FolderInfo { linked: false, url: None, last_sync: None, pending: vec![] });
    }
    let st = SyncState::load(&dir).map_err(err)?;
    let r = remote(&app).await?;
    let pending = engine::status(&dir, r.as_ref(), &SyncOptions::default()).await.map_err(err)?;
    Ok(FolderInfo {
        linked: true,
        url: Some(folder_url(&st.remote_root_id)),
        last_sync: st.last_sync.map(|t| t.to_rfc3339()),
        pending,
    })
}

#[tauri::command]
async fn sync_dir(
    path: String,
    mode: Option<Mode>,
    dry_run: Option<bool>,
    on_conflict: Option<ConflictPolicy>,
    window: Window,
    app: State<'_, App>,
) -> CmdResult<Summary> {
    let dir = PathBuf::from(&path);
    let r = remote(&app).await?;
    // The 0.1 UI synced any folder directly; keep that by linking on first use.
    // A preview must not create anything.
    if !dry_run.unwrap_or(false) {
        engine::init(&dir, r.as_ref(), InitOptions::default()).await.map_err(err)?;
    }
    let opts = SyncOptions {
        mode: mode.unwrap_or_default(),
        conflict: on_conflict.unwrap_or_default(),
        dry_run: dry_run.unwrap_or(false),
        ..Default::default()
    };
    let mut sink = |e: Event| {
        let _ = window.emit("sync-event", &e);
    };
    engine::sync(&dir, r.as_ref(), &opts, &mut sink).await.map_err(err)
}

fn main() {
    dotenv::dotenv().ok();
    tauri::Builder::default()
        .manage(App::default())
        .setup(|app| {
            #[cfg(debug_assertions)]
            if let Some(w) = app.get_window("main") {
                w.set_title("GDrive Sync (dev)").ok();
            }
            let _ = app;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![sign_in, sign_out, check_cache, folder_info, sync_dir])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
