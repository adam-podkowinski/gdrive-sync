# GDrive Sync

Keep a local folder in sync with a Google Drive folder, from the **command line**, from **VS Code**, or from a small **desktop app**.

```text
~/notes  ⇄  My Drive / GDrive Sync / notes
```

- **Two-way, push-only or pull-only** sync with a dry-run preview.
- **Never loses edits.** A three-way comparison against the last sync tells which side changed. Files edited on both sides become *conflicts*. They are never silently overwritten: you resolve them as keep local, keep Drive or keep both.
- **Recoverable deletes.** Local deletions go to the Drive trash. Drive deletions are moved into `.gdrive-sync-trash/` locally. A run that would delete more than half of your files is refused.
- **Fast.** Only changed files are transferred, detected by size and mtime and then confirmed by MD5. Large files use resumable uploads.
- **`.gdriveignore`** with gitignore syntax. Sensible defaults: `.git/`, `node_modules/`, `target/`, editor swap files…
- **VS Code extension**: status bar, pending-changes view, diff against the Drive version, sync on save, Explorer context menu.
- **`watch` mode** for continuous background sync. Machine-readable **`--json`** output for scripts.

| Component | Where | What it is |
| --- | --- | --- |
| CLI `gdrive-sync` | [`crates/cli`](crates/cli) | The main tool. Also powers the VS Code extension. |
| VS Code extension | [`vscode-extension`](vscode-extension) | Editor integration on top of the CLI. |
| Desktop app | [`src-tauri`](src-tauri) + [`src`](src) | Tauri + Svelte GUI. |
| Sync engine | [`crates/core`](crates/core) | Shared Rust library with the tests. |

All three front-ends share the same sign-in. Log in once and the others are signed in too.

---

## Quick start (5 minutes)

### 1. Install the CLI

You need [Rust](https://rustup.rs) (stable).

```sh
git clone https://github.com/adam-podkowinski/gdrive-sync
cd gdrive-sync
cargo install --path crates/cli      # installs `gdrive-sync` into ~/.cargo/bin
gdrive-sync --version
```

### 2. Create a Google OAuth client (one time)

Google requires every app that accesses Drive to have an OAuth client. Creating one is free and takes about 3 minutes:

1. Open <https://console.cloud.google.com/>, then create a project (or pick an existing one).
2. **APIs & Services → Library** → enable the **Google Drive API**.
3. **APIs & Services → OAuth consent screen**:
   - choose **External**
   - fill in the app name and your email
   - under **Test users**, add your own Google account
4. **APIs & Services → Credentials → Create credentials → OAuth client ID**:
   - set **Application type** to **Desktop app**
   - click **Create**, then **Download JSON**

Every field explained: **[docs/google-cloud-setup.md](docs/google-cloud-setup.md)**.

### 3. Sign in

```sh
gdrive-sync auth login --client-secret-file ~/Downloads/client_secret_XXXX.json
```

A browser tab opens. Approve access and the CLI prints `Signed in as you@gmail.com`. The client file is stored, so next time `gdrive-sync auth login` alone is enough. No browser available (SSH, WSL, Docker)? Open the printed URL on any machine that can reach this one's `localhost`, or see [troubleshooting](docs/troubleshooting.md#signing-in-on-a-headless-machine).

> While the consent screen is in *Testing* mode, Google shows an "unverified app" warning. Click **Continue**: it is your own client. Testing-mode tokens expire after 7 days. Publish the consent screen (it stays unverified, which is fine for personal use) to avoid re-logging weekly.

### 4. Link a folder and sync

```sh
cd ~/notes
gdrive-sync init          # creates "GDrive Sync/notes" in My Drive
gdrive-sync status        # preview: what would be uploaded/downloaded
gdrive-sync sync          # do it
```

Keep it running in the background:

```sh
gdrive-sync watch         # syncs on local changes + checks Drive every 60 s
```

---

## Using it from VS Code

1. Install the CLI (steps 1–3 above).
2. Install the extension: `cd vscode-extension && npm install && npm run package`, then `code --install-extension gdrive-sync-vscode-*.vsix`.
3. Open your folder, run **GDrive Sync: Link Folder to Google Drive…**, and you're done.

You get a status bar item (`✓ GDrive`, `☁ GDrive 3`, `⚠ GDrive 1`) and a **GDrive Sync** view in the Explorer listing pending changes. Click a file to diff it against Drive; resolve conflicts inline. Turn on **sync on save** with *GDrive Sync: Toggle Sync on Save*. Full guide: [vscode-extension/README.md](vscode-extension/README.md).

The repository also ships `.vscode/tasks.json` entries (*gdrive-sync: sync this workspace*, *gdrive-sync: watch this workspace*), so you can run the CLI from **Terminal → Run Task** without the extension.

## Using the desktop app

```sh
yarn install
yarn tauri dev        # or: yarn tauri build
```

On Linux, install the [Tauri v1 prerequisites](https://v1.tauri.app/v1/guides/getting-started/prerequisites) first (`libwebkit2gtk-4.0-dev`, …). Pick your `client_secret.json`, sign in, choose a folder, choose a direction and a conflict policy, and press **Sync**.

---

## Command reference (short)

| Command | Purpose |
| --- | --- |
| `gdrive-sync auth login [--client-secret-file F] [--no-browser]` | Sign in |
| `gdrive-sync auth status` / `auth logout` | Show account / forget tokens |
| `gdrive-sync init [DIR] [--name N \| --folder-id ID] [--force]` | Link DIR to a Drive folder |
| `gdrive-sync status [DIR]` | Show pending changes |
| `gdrive-sync sync \| push \| pull [DIR]` | Two-way / upload-only / download-only |
| &nbsp;&nbsp;`-n, --dry-run` | Preview only |
| &nbsp;&nbsp;`--on-conflict skip\|local\|remote\|both` | Conflict policy (default `skip`) |
| &nbsp;&nbsp;`--only PATH` (repeatable) | Restrict to some files/folders |
| &nbsp;&nbsp;`--no-delete`, `--allow-mass-delete` | Deletion safety switches |
| `gdrive-sync watch [DIR] [--interval S] [--debounce S] [--poll] [--mode M]` | Continuous sync |
| `gdrive-sync fetch PATH -o FILE` | Download the Drive version of a file |
| `gdrive-sync open [PATH] [--print]` | Open the folder/file in Drive |
| `gdrive-sync ignore init` / `ignore check PATH` | Create / test `.gdriveignore` |
| `gdrive-sync doctor` | Diagnose setup problems |

Every command works from any subfolder of a linked folder, and accepts `--json`. Full reference with examples and exit codes: **[docs/cli.md](docs/cli.md)**.

## Learn more

- [How syncing works](docs/how-sync-works.md): state file, change detection, conflicts, deletions, Google Docs files.
- [Troubleshooting](docs/troubleshooting.md): `access_denied`, expired tokens, WSL, duplicates, "remote folder missing"…
- [CHANGELOG](CHANGELOG.md)

## Development

```sh
cargo test --workspace            # engine + CLI (no Google account needed: uses an in-memory Drive)
cargo clippy --workspace --all-targets
(cd vscode-extension && npm install && npm test)
yarn install && yarn run check    # Svelte/TypeScript checks for the desktop UI
```

The desktop app (`src-tauri/`) has its own `Cargo.lock` and needs WebKit, so it is not part of the Cargo workspace. Build it with `yarn tauri build`. CI (`.github/workflows/ci.yml`) runs the Rust checks on Linux, macOS and Windows, and the extension and desktop checks on Linux.

## License

The Rust crates in [`crates/`](crates), the [VS Code extension](vscode-extension), the documentation in [`docs/`](docs) and the CI configuration are available under the [MIT License](LICENSE).

The desktop app ([`src-tauri/`](src-tauri) and [`src/`](src)) descends from the original [gdrive-sync](https://github.com/adam-podkowinski/gdrive-sync) by Adam Podkowiński, which did not state a license when this work was done. Those files are not covered by the MIT License above; their terms are up to the original author.
