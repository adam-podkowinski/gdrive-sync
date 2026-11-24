//! `gdrive-sync` command-line interface.
//!
//! With `--json` every line on stdout is one JSON object (`{"type": ...}`):
//! that is the protocol used by the VS Code extension. Human-readable output
//! goes to stdout, diagnostics to stderr.
//!
//! Exit codes: 0 success · 1 error · 2 finished with conflicts or failed items
//! · 3 not signed in / not initialised.

use anyhow::Context;
use clap::{Args, Parser, Subcommand, ValueEnum};
use gdrive_sync_core::auth::{self, LoginOptions};
use gdrive_sync_core::config::{self, ClientCredentials};
use gdrive_sync_core::engine::{self, InitOptions, SyncOptions};
use gdrive_sync_core::local::{Ignore, IGNORE_TEMPLATE};
use gdrive_sync_core::remote::{file_url, folder_url};
use gdrive_sync_core::state::{Kind, SyncState, IGNORE_FILE};
use gdrive_sync_core::{Action, ActionKind, ConflictPolicy, Error, Event, Mode, Summary};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "gdrive-sync", version, about = "Keep a local folder in sync with Google Drive", long_about = None)]
struct Cli {
    /// Emit machine-readable JSON lines (used by the VS Code extension).
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in, sign out, or show the signed-in account.
    #[command(subcommand)]
    Auth(AuthCmd),
    /// Link a directory to a Drive folder (default: "GDrive Sync/<dir name>").
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Drive folder name to create/use under "GDrive Sync".
        #[arg(long)]
        name: Option<String>,
        /// Use this existing Drive folder id instead (from its URL).
        #[arg(long, conflicts_with = "name")]
        folder_id: Option<String>,
        /// Re-link even if the directory is already initialised.
        #[arg(long)]
        force: bool,
    },
    /// Show what a sync would do, without changing anything.
    Status {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Two-way sync.
    Sync(SyncArgs),
    /// Upload local changes only.
    Push(SyncArgs),
    /// Download Drive changes only.
    Pull(SyncArgs),
    /// Keep syncing: on local file changes and every --interval seconds.
    Watch {
        #[command(flatten)]
        sync: SyncArgs,
        /// Seconds between checks for changes made in Drive (0 = only on local changes).
        #[arg(long, default_value_t = 60)]
        interval: u64,
        /// Wait this many seconds after the last local change before syncing.
        #[arg(long, default_value_t = 2)]
        debounce: u64,
        /// Poll the filesystem instead of using native events (needed for
        /// network drives and WSL paths under /mnt).
        #[arg(long)]
        poll: bool,
        /// Which direction to sync in watch mode.
        #[arg(long, value_enum, default_value_t = ModeArg::Sync)]
        mode: ModeArg,
    },
    /// Download the Drive version of a file (e.g. to diff it against yours).
    Fetch {
        /// Path relative to the synced directory.
        path: String,
        /// Where to write it.
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Print (and optionally open) the Drive URL of the folder or a file.
    Open {
        /// Path relative to the synced directory (default: the folder itself).
        #[arg(default_value = "")]
        path: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Only print the URL, do not launch a browser.
        #[arg(long)]
        print: bool,
    },
    /// Manage .gdriveignore.
    #[command(subcommand)]
    Ignore(IgnoreCmd),
    /// Show where config, tokens and credentials live, and check the setup.
    Doctor {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
}

#[derive(Subcommand)]
enum AuthCmd {
    /// Sign in with a Google "Desktop app" OAuth client.
    Login {
        /// The client_secret_*.json downloaded from Google Cloud console (stored for later).
        #[arg(long)]
        client_secret_file: Option<PathBuf>,
        #[arg(long, env = "GDRIVE_SYNC_CLIENT_ID", hide_env_values = true)]
        client_id: Option<String>,
        #[arg(long, env = "GDRIVE_SYNC_CLIENT_SECRET", hide_env_values = true)]
        client_secret: Option<String>,
        /// Do not try to open a browser; just print the URL.
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget cached tokens.
    Logout,
    /// Show the signed-in account.
    Status,
}

#[derive(Subcommand)]
enum IgnoreCmd {
    /// Create a commented .gdriveignore template.
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Tell whether a path is ignored.
    Check {
        path: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
}

#[derive(Args, Clone)]
struct SyncArgs {
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Show the plan without changing anything.
    #[arg(short = 'n', long)]
    dry_run: bool,
    /// What to do with files changed on both sides.
    #[arg(long, value_enum, default_value_t = ConflictArg::Skip)]
    on_conflict: ConflictArg,
    /// Never delete anything (on either side).
    #[arg(long)]
    no_delete: bool,
    /// Allow deleting more than half of the tracked files in one run.
    #[arg(long)]
    allow_mass_delete: bool,
    /// Only sync these paths (relative to the directory); repeatable.
    #[arg(long = "only", value_name = "PATH")]
    only: Vec<String>,
}

#[derive(ValueEnum, Clone, Copy)]
enum ConflictArg {
    /// Leave both versions alone and report the conflict.
    Skip,
    /// Local version wins.
    Local,
    /// Drive version wins.
    Remote,
    /// Keep local, save the Drive version as "name (conflict <time>).ext".
    Both,
}

#[derive(ValueEnum, Clone, Copy)]
enum ModeArg {
    Sync,
    Push,
    Pull,
}

impl From<ConflictArg> for ConflictPolicy {
    fn from(c: ConflictArg) -> Self {
        match c {
            ConflictArg::Skip => ConflictPolicy::Skip,
            ConflictArg::Local => ConflictPolicy::Local,
            ConflictArg::Remote => ConflictPolicy::Remote,
            ConflictArg::Both => ConflictPolicy::Both,
        }
    }
}

impl From<ModeArg> for Mode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Sync => Mode::Sync,
            ModeArg::Push => Mode::Push,
            ModeArg::Pull => Mode::Pull,
        }
    }
}

struct Out {
    json: bool,
}

impl Out {
    fn emit(&self, v: serde_json::Value) {
        println!("{v}");
    }

    fn event(&self, e: &Event) {
        if self.json {
            self.emit(serde_json::to_value(e).unwrap_or_default());
            return;
        }
        match e {
            Event::Scanning { dir } => eprintln!("Scanning {dir} …"),
            Event::Warning { message } => eprintln!("warning: {message}"),
            Event::Planned { actions } if actions.is_empty() => {
                println!("Everything is up to date.")
            }
            Event::Planned { .. } => {}
            Event::ActionStarted { .. } => {}
            Event::ActionDone { action } => println!("{}", describe(action)),
            Event::ActionFailed { action, error } => {
                eprintln!("FAILED {}: {error}", describe(action))
            }
            Event::Finished { summary } => print_summary(summary),
        }
    }
}

fn symbol(k: ActionKind) -> &'static str {
    match k {
        ActionKind::CreateRemoteFolder => "↑ mkdir  ",
        ActionKind::Upload => "↑ new    ",
        ActionKind::Update => "↑ update ",
        ActionKind::TrashRemote => "↑ trash  ",
        ActionKind::CreateLocalFolder => "↓ mkdir  ",
        ActionKind::Download => "↓ get    ",
        ActionKind::DeleteLocal => "↓ remove ",
        ActionKind::SaveConflictCopy => "↓ copy   ",
        ActionKind::Conflict => "! conflict",
        _ => "  ",
    }
}

fn describe(a: &Action) -> String {
    match &a.detail {
        Some(d) => format!("{} {}  ({d})", symbol(a.kind), a.path),
        None => format!("{} {}", symbol(a.kind), a.path),
    }
}

fn print_summary(s: &Summary) {
    let mut parts = vec![];
    for (n, label) in [
        (s.uploaded, "uploaded"),
        (s.updated, "updated"),
        (s.downloaded, "downloaded"),
        (s.folders_created, "folders created"),
        (s.trashed_remote, "moved to Drive trash"),
        (s.deleted_local, "moved to .gdrive-sync-trash"),
        (s.conflict_copies, "conflict copies saved"),
        (s.failed, "failed"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {label}"));
        }
    }
    let prefix = if s.dry_run {
        "Dry run — would have: "
    } else {
        ""
    };
    if !parts.is_empty() {
        println!("{prefix}{}", parts.join(", "));
    }
    if !s.conflicts.is_empty() {
        println!(
            "{} conflict(s) left untouched. Resolve with --on-conflict local|remote|both (optionally --only <path>).",
            s.conflicts.len()
        );
    }
}

fn exit_code(e: &anyhow::Error) -> i32 {
    match e.downcast_ref::<Error>() {
        Some(Error::NotSignedIn | Error::NotInitialised(_) | Error::MissingCredentials(_)) => 3,
        _ => 1,
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let out = Out { json: cli.json };
    let code = match run(cli.command, &out).await {
        Ok(code) => code,
        Err(e) => {
            let code = exit_code(&e);
            if out.json {
                out.emit(json!({"type": "error", "message": format!("{e:#}"), "code": code}));
            } else {
                eprintln!("error: {e:#}");
            }
            code
        }
    };
    std::process::exit(code);
}

/// Resolves the directory argument to the enclosing synced root, so commands
/// work from any subfolder (like git).
fn root_of(dir: &Path) -> anyhow::Result<PathBuf> {
    engine::find_root(dir).ok_or_else(|| Error::NotInitialised(dir.to_path_buf()).into())
}

async fn connect(out: &Out) -> anyhow::Result<gdrive_sync_core::drive::DriveRemote> {
    Ok(auth::connect_cached(login_opts(out, false)).await?)
}

fn login_opts(out: &Out, no_browser: bool) -> LoginOptions {
    let json = out.json;
    LoginOptions {
        credentials: None,
        open_browser: !no_browser,
        on_url: Arc::new(move |url: &str| {
            if json {
                println!("{}", json!({"type": "auth_url", "url": url}));
            } else {
                eprintln!("Sign in to Google Drive in your browser. If it did not open, visit:\n\n  {url}\n");
            }
        }),
    }
}

fn sync_options(a: &SyncArgs, mode: Mode) -> SyncOptions {
    SyncOptions {
        mode,
        conflict: a.on_conflict.into(),
        dry_run: a.dry_run,
        deletes: !a.no_delete,
        only: a
            .only
            .iter()
            .map(|p| p.trim_matches('/').replace('\\', "/"))
            .collect(),
        allow_mass_delete: a.allow_mass_delete,
    }
}

async fn do_sync(out: &Out, a: &SyncArgs, mode: Mode) -> anyhow::Result<i32> {
    let dir = root_of(&a.dir)?;
    let remote = connect(out).await?;
    let mut sink = |e: Event| out.event(&e);
    let summary = engine::sync(&dir, &remote, &sync_options(a, mode), &mut sink).await?;
    Ok(if summary.is_clean() { 0 } else { 2 })
}

async fn run(cmd: Command, out: &Out) -> anyhow::Result<i32> {
    match cmd {
        Command::Auth(AuthCmd::Login {
            client_secret_file,
            client_id,
            client_secret,
            no_browser,
        }) => {
            let creds = match (client_secret_file, client_id, client_secret) {
                (Some(f), _, _) => Some(ClientCredentials::import_secret_file(&f)?),
                (None, Some(i), Some(s)) => ClientCredentials::new(i, s),
                _ => None,
            };
            let opts = LoginOptions {
                credentials: creds,
                ..login_opts(out, no_browser)
            };
            let remote = auth::login(opts).await?;
            let who = gdrive_sync_core::Remote::whoami(&remote).await?;
            if out.json {
                out.emit(json!({"type": "signed_in", "account": who}));
            } else {
                println!("Signed in as {who}.");
            }
            Ok(0)
        }
        Command::Auth(AuthCmd::Logout) => {
            auth::logout()?;
            if out.json {
                out.emit(json!({"type": "signed_out"}));
            } else {
                println!("Signed out (cached tokens removed).");
            }
            Ok(0)
        }
        Command::Auth(AuthCmd::Status) => {
            let remote = connect(out).await?;
            let who = gdrive_sync_core::Remote::whoami(&remote).await?;
            if out.json {
                out.emit(json!({"type": "signed_in", "account": who}));
            } else {
                println!("Signed in as {who}.");
            }
            Ok(0)
        }
        Command::Init {
            dir,
            name,
            folder_id,
            force,
        } => {
            let dir = dir
                .canonicalize()
                .with_context(|| format!("{} does not exist", dir.display()))?;
            let remote = connect(out).await?;
            let st = engine::init(
                &dir,
                &remote,
                InitOptions {
                    name,
                    folder_id,
                    force,
                },
            )
            .await?;
            let url = folder_url(&st.remote_root_id);
            if out.json {
                out.emit(json!({"type": "initialised", "dir": dir, "remote_id": st.remote_root_id, "url": url}));
            } else {
                println!(
                    "{} is linked to Drive folder {:?}\n  {url}",
                    dir.display(),
                    st.remote_root_name
                );
                println!("Next: `gdrive-sync status` to preview, then `gdrive-sync sync`.");
            }
            Ok(0)
        }
        Command::Status { dir } => {
            let dir = root_of(&dir)?;
            let remote = connect(out).await?;
            let actions = engine::status(&dir, &remote, &SyncOptions::default()).await?;
            let st = SyncState::load(&dir)?;
            if out.json {
                out.emit(json!({
                    "type": "status",
                    "dir": dir,
                    "remote_id": st.remote_root_id,
                    "last_sync": st.last_sync,
                    "actions": actions,
                }));
            } else if actions.is_empty() {
                println!("Everything is up to date.");
            } else {
                for a in &actions {
                    println!("{}", describe(a));
                }
                println!(
                    "\n{} pending change(s). Run `gdrive-sync sync` to apply.",
                    actions.len()
                );
            }
            Ok(0)
        }
        Command::Sync(a) => do_sync(out, &a, Mode::Sync).await,
        Command::Push(a) => do_sync(out, &a, Mode::Push).await,
        Command::Pull(a) => do_sync(out, &a, Mode::Pull).await,
        Command::Watch {
            sync,
            interval,
            debounce,
            poll,
            mode,
        } => watch(out, sync, mode.into(), interval, debounce, poll).await,
        Command::Fetch { path, output, dir } => {
            let dir = root_of(&dir)?;
            let remote = connect(out).await?;
            let rel = path.trim_matches('/').replace('\\', "/");
            engine::fetch(&dir, &remote, &rel, &output).await?;
            if out.json {
                out.emit(json!({"type": "fetched", "path": rel, "output": output}));
            } else {
                println!("Saved Drive version of {rel} to {}", output.display());
            }
            Ok(0)
        }
        Command::Open { path, dir, print } => {
            let dir = root_of(&dir)?;
            let rel = path.trim_matches('/').replace('\\', "/");
            let (id, kind) = engine::remote_id_of(&dir, &rel)?;
            let url = if kind == Kind::Folder {
                folder_url(&id)
            } else {
                file_url(&id)
            };
            if out.json {
                out.emit(json!({"type": "url", "url": url}));
            } else {
                println!("{url}");
            }
            if !print && !out.json {
                let _ = open_url(&url);
            }
            Ok(0)
        }
        Command::Ignore(IgnoreCmd::Init { dir }) => {
            let path = dir.join(IGNORE_FILE);
            if path.exists() {
                anyhow::bail!("{} already exists", path.display());
            }
            std::fs::write(&path, IGNORE_TEMPLATE)
                .with_context(|| format!("writing {}", path.display()))?;
            if out.json {
                out.emit(json!({"type": "created", "path": path}));
            } else {
                println!("Created {}", path.display());
            }
            Ok(0)
        }
        Command::Ignore(IgnoreCmd::Check { path, dir }) => {
            let dir = root_of(&dir)?;
            let rel = path.trim_matches('/').replace('\\', "/");
            let is_dir = dir.join(&rel).is_dir();
            let ignored = Ignore::load(&dir)?.is_ignored(&rel, is_dir);
            if out.json {
                out.emit(json!({"type": "ignore_check", "path": rel, "ignored": ignored}));
            } else {
                println!("{rel}: {}", if ignored { "ignored" } else { "synced" });
            }
            Ok(if ignored { 0 } else { 1 })
        }
        Command::Doctor { dir } => doctor(out, &dir).await,
    }
}

fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut c = std::process::Command::new("cmd");
    #[cfg(target_os = "windows")]
    c.args(["/C", "start", "", url]);
    #[cfg(target_os = "macos")]
    let mut c = std::process::Command::new("open");
    #[cfg(target_os = "macos")]
    c.arg(url);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut c = std::process::Command::new("xdg-open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    c.arg(url);
    c.spawn().map(|_| ())
}

async fn doctor(out: &Out, dir: &Path) -> anyhow::Result<i32> {
    let creds = ClientCredentials::resolve(None);
    let signed_in = auth::is_signed_in();
    let account = if signed_in && creds.is_ok() {
        match connect(out).await {
            Ok(r) => gdrive_sync_core::Remote::whoami(&r).await.ok(),
            Err(_) => None,
        }
    } else {
        None
    };
    let root = engine::find_root(dir);
    let checks = json!({
        "type": "doctor",
        "version": env!("CARGO_PKG_VERSION"),
        "config_dir": config::config_dir(),
        "tokens_file": config::tokens_path(),
        "client_credentials": creds.as_ref().map(|_| "found").unwrap_or("missing"),
        "signed_in": signed_in,
        "account": account,
        "sync_root": root,
    });
    if out.json {
        out.emit(checks);
    } else {
        let ok = |b: bool| if b { "✔" } else { "✘" };
        println!("gdrive-sync {}", env!("CARGO_PKG_VERSION"));
        println!("config dir        {}", config::config_dir().display());
        println!(
            "{} OAuth client    {}",
            ok(creds.is_ok()),
            match &creds {
                Ok(_) => "found".to_string(),
                Err(e) => e.to_string(),
            }
        );
        println!(
            "{} signed in       {}",
            ok(account.is_some()),
            account
                .as_deref()
                .unwrap_or("no — run `gdrive-sync auth login`")
        );
        match &root {
            Some(r) => println!("✔ sync folder     {}", r.display()),
            None => println!(
                "✘ sync folder     {} is not initialised — run `gdrive-sync init`",
                dir.display()
            ),
        }
    }
    Ok(if creds.is_ok() && account.is_some() {
        0
    } else {
        3
    })
}

async fn watch(
    out: &Out,
    args: SyncArgs,
    mode: Mode,
    interval: u64,
    debounce: u64,
    poll: bool,
) -> anyhow::Result<i32> {
    use notify::{Config, PollWatcher, RecommendedWatcher, RecursiveMode, Watcher};

    let dir = root_of(&args.dir)?;
    let remote = connect(out).await?;
    let ignore = Ignore::load(&dir)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

    let root = dir.clone();
    let handler = move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            let relevant = ev.paths.iter().any(|p| {
                p.strip_prefix(&root)
                    .ok()
                    .map(gdrive_sync_core::state::rel_to_string)
                    .is_some_and(|rel| !rel.is_empty() && !ignore.is_ignored(&rel, p.is_dir()))
            });
            if relevant {
                let _ = tx.send(());
            }
        }
    };
    let mut _watcher: Box<dyn Watcher> = if poll {
        Box::new(PollWatcher::new(
            handler,
            Config::default().with_poll_interval(Duration::from_secs(2)),
        )?)
    } else {
        Box::new(RecommendedWatcher::new(handler, Config::default())?)
    };
    _watcher.watch(&dir, RecursiveMode::Recursive)?;

    if out.json {
        out.emit(json!({"type": "watching", "dir": dir}));
    } else {
        eprintln!("Watching {} (Ctrl+C to stop)…", dir.display());
    }

    let opts = SyncOptions {
        dry_run: false,
        ..sync_options(&args, mode)
    };
    let tick = if interval == 0 {
        Duration::from_secs(365 * 24 * 3600)
    } else {
        Duration::from_secs(interval)
    };
    let mut timer = tokio::time::interval(tick);
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = timer.tick() => {}
            Some(()) = rx.recv() => {
                // Debounce: wait until the tree has been quiet for `debounce` seconds.
                while let Ok(Some(())) = tokio::time::timeout(Duration::from_secs(debounce), rx.recv()).await {}
            }
        }
        let mut sink = |e: Event| match &e {
            // Keep watch output quiet when nothing happens.
            Event::Planned { actions } if actions.is_empty() && !out.json => {}
            Event::Scanning { .. } if !out.json => {}
            _ => out.event(&e),
        };
        match engine::sync(&dir, &remote, &opts, &mut sink).await {
            Ok(_) | Err(Error::Locked(_)) => {}
            Err(e) => {
                if out.json {
                    out.emit(json!({"type": "error", "message": e.to_string(), "code": 1}));
                } else {
                    eprintln!("error: {e}");
                }
            }
        }
        // Drain events caused by our own downloads.
        while rx.try_recv().is_ok() {}
    }
    Ok(0)
}
