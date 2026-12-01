# Changelog

## 0.2.0

### New
- **`gdrive-sync` CLI**: `auth`, `init`, `status`, `sync`, `push`, `pull`, `watch`, `fetch`, `open`, `ignore`, `doctor`. Every command has `--json` line output and documented exit codes.
- **VS Code extension** (`vscode-extension/`):
  - status bar item and a pending-changes view
  - diff against the Drive version, inline conflict resolution
  - sync on save, Drive polling, Explorer context menu
  - guided sign-in and folder linking
- **`gdrive-sync-core`** library shared by every front-end, with unit and end-to-end tests against an in-memory Drive.
- **Two-way sync** with three-way change detection. Conflict policies: `skip`, `local`, `remote`, `both`.
- **Deletion propagation**: deletions go to the Drive trash or the local `.gdrive-sync-trash/`. Mass-delete guard.
- `.gdriveignore` with sensible defaults, `--dry-run` everywhere, `--only PATH`.
- Desktop app:
  - folder picker and `client_secret.json` picker
  - sync direction, conflict policy, dry run
  - live progress log, summary, pending-changes count, "open in Drive"
- Documentation: Google Cloud setup guide, CLI reference, how sync works, troubleshooting. Repository-level `.vscode` launch configs, tasks and extension recommendations. CI: engine and CLI on Linux, macOS and Windows; extension and desktop app on Linux.

### Fixed
- Folder lookup searched the **whole Drive** by name and could reuse an unrelated folder. It is now scoped to the parent and excludes trashed items.
- Every sync re-uploaded **every file**. Only changed files are transferred now.
- Deleting files was never propagated.
- Crashes (`unwrap`) on network errors, missing parents, unreadable files or non-UTF-8 paths are replaced by error messages, and the failing item is skipped.
- State stored absolute paths, so moving the folder broke syncing. It now stores relative paths, with automatic migration.
- Path handling assumed `/` separators, which broke on Windows.
- The deprecated out-of-band OAuth redirect is replaced by the loopback redirect. The sign-in URL is shown when no browser can be opened.
- Tokens were stored at a hard-coded `$HOME/.config/google_tokens`. They now live in the platform config directory with `0600` permissions (migrated automatically).
- Downloads are atomic, and state writes are atomic and incremental.
- Large files use resumable uploads, with a proper MIME type instead of `application/octet-stream`.
- The Tauri `distDir` pointed at `../target` instead of SvelteKit's `../build` output.
