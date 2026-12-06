# GDrive Sync for VS Code

Keep a workspace folder in sync with a Google Drive folder without leaving the editor.

- **Status bar**: shows whether you're up to date, how many changes are pending, and any conflicts. Click it for every action.
- **Pending changes view** (Explorer → *GDrive Sync*): outgoing, incoming and conflicting files, grouped. Click a modified file to **diff your copy against the Drive version**.
- **Conflict resolution**: keep local, keep Drive, or keep both. Optionally compare first.
- **Sync on save**: debounced automatic push (or two-way sync) after saves, creates, deletes and renames.
- **Polling**: optionally pull changes made in Drive every N seconds.
- **Explorer context menu**: *Push to Google Drive*, *Pull from Google Drive*, *Compare with Drive Version*, *Open in Google Drive* for any file or folder.
- **Safe by default**: conflicts are never auto-overwritten. Deletions go to the Drive trash or to `.gdrive-sync-trash/`. A run that would delete more than half your files is refused.

The extension is a thin UI over the [`gdrive-sync` CLI](https://github.com/adam-podkowinski/gdrive-sync/blob/master/docs/cli.md), so whatever you do in VS Code you can also script in a terminal or CI.

## Setup (once)

1. **Install the CLI.** From a clone of the repository:
   ```sh
   cargo install --path crates/cli
   ```
   This puts `gdrive-sync` on your `PATH` (`~/.cargo/bin`). If you install it somewhere else, set **`gdriveSync.cliPath`**.
2. **Create a Google OAuth client** (a free *Desktop app* client in Google Cloud) and download its `client_secret_….json`. Step-by-step instructions: [docs/google-cloud-setup.md](https://github.com/adam-podkowinski/gdrive-sync/blob/master/docs/google-cloud-setup.md).
3. Run **GDrive Sync: Sign In to Google Drive** from the Command Palette. Pick the JSON file when asked, then approve access in the browser. If no browser opens (SSH, WSL, containers), click **Open** or **Copy URL** in the notification.
4. Run **GDrive Sync: Link Folder to Google Drive…**. Choose `GDrive Sync/<folder name>` (the default), a custom name, or an existing Drive folder URL.
5. Click **Preview** to see what the first sync would do, then **Sync Now**.

## Daily use

| You want to… | Do this |
| --- | --- |
| Sync everything | Click the status bar item → *Sync now*, or the ⟳ button in the GDrive Sync view |
| Only upload / only download | *GDrive Sync: Push Local Changes* / *Pull Drive Changes* |
| See what would happen | *GDrive Sync: Preview Sync (dry run)* (details in the log) |
| Sync one file or folder | Right-click it in the Explorer → *Push to Google Drive* / *Pull from Google Drive* |
| Check a file against Drive | Right-click → *Compare with Drive Version*, or click it in the GDrive Sync view |
| Fix a conflict | Hover it in the GDrive Sync view → ✓ (*Resolve Conflict…*) |
| Sync automatically | *GDrive Sync: Toggle Sync on Save* and/or set `gdriveSync.pollIntervalSeconds` |
| Stop syncing build output | *GDrive Sync: Create .gdriveignore*, then add patterns (gitignore syntax) |
| Something's wrong | *GDrive Sync: Check Setup (doctor)* and *GDrive Sync: Show Log* |

## Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `gdriveSync.cliPath` | `gdrive-sync` | Path to the CLI binary |
| `gdriveSync.syncOnSave` | `false` | Sync automatically after file changes |
| `gdriveSync.syncOnSaveMode` | `push` | `push` (upload only) or `sync` (two-way) for automatic runs |
| `gdriveSync.debounceMs` | `2000` | Quiet period before an automatic sync |
| `gdriveSync.pollIntervalSeconds` | `0` | Pull Drive changes every N seconds (0 = off, minimum 15) |
| `gdriveSync.conflictPolicy` | `skip` | `skip` (ask me), `local`, `remote`, or `both` |
| `gdriveSync.propagateDeletes` | `true` | Mirror deletions (recoverably) |
| `gdriveSync.showNotifications` | `true` | Notify after manual syncs |

## Development

```sh
cd vscode-extension
npm install
npm test           # compiles and runs the unit tests
npm run package    # builds gdrive-sync-vscode-<version>.vsix
```

Open the repository in VS Code and press **F5** (the *Run Extension* launch configuration) to try it in an Extension Development Host. Install a built package with `code --install-extension gdrive-sync-vscode-0.2.0.vsix`.
