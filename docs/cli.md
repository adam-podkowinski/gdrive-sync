# `gdrive-sync` CLI reference

```text
gdrive-sync [--json] <command> [options]
```

- `DIR` defaults to the current directory. Commands that operate on a linked folder search upwards for `.gdrive-sync.json`, like git does, so you can run them from any subfolder.
- `--json` switches stdout to one JSON object per line (see [JSON output](#json-output)).
- `gdrive-sync <command> --help` shows every option.

## Authentication

### `auth login`

```sh
gdrive-sync auth login --client-secret-file client_secret.json   # first time
gdrive-sync auth login                                           # later
gdrive-sync auth login --no-browser                              # just print the URL
```

Starts Google's sign-in in your browser. The CLI listens on a random `127.0.0.1` port for the redirect. Credentials are resolved in this order:
1. `--client-secret-file` (imported for later use)
2. `--client-id`/`--client-secret`
3. `GDRIVE_SYNC_CLIENT_ID`/`GDRIVE_SYNC_CLIENT_SECRET`
4. legacy `CLIENT_ID`/`CLIENT_SECRET`
5. the previously imported file

### `auth status`, `auth logout`

Print the signed-in account, or delete the cached tokens.

## Linking

### `init`

```sh
gdrive-sync init                       # → My Drive/GDrive Sync/<dir name>
gdrive-sync init ~/thesis --name "Thesis 2026"
gdrive-sync init --folder-id 1AbCdEf…  # an existing folder (the id is the last part of its URL)
gdrive-sync init --force               # re-link (e.g. after the Drive folder was deleted)
```

Writes `.gdrive-sync.json` into the folder. If the Drive folder already contains files, the first sync merges:
- identical files are just recorded
- files that exist on one side are copied
- files that differ on both sides become conflicts

## Syncing

### `status`

Lists what `sync` would do, grouped by symbol:

```text
↑ new     report.pdf
↑ update  notes/todo.md
↓ get     shared/plan.xlsx
↑ trash   old.txt
! conflict  draft.docx  (changed both locally and in Drive since the last sync)
```

### `sync`, `push`, `pull`

| Command | Local → Drive | Drive → local |
| --- | --- | --- |
| `sync` | ✔ | ✔ |
| `push` | ✔ (also re-uploads files that vanished from Drive) | — |
| `pull` | — | ✔ |

Options:

| Option | Meaning |
| --- | --- |
| `-n`, `--dry-run` | Print the plan, change nothing |
| `--on-conflict skip` | *(default)* leave both versions, report the path, exit code 2 |
| `--on-conflict local` | local wins (Drive keeps the old version in its *Manage versions* history) |
| `--on-conflict remote` | Drive wins (only files that conflict are replaced) |
| `--on-conflict both` | (`sync`/`push`) keep local, save Drive's version as `name (conflict 2026-11-25 143210).ext` |
| `--only PATH` | restrict to a file or folder; repeat for several |
| `--no-delete` | never delete or trash anything |
| `--allow-mass-delete` | lift the safety limit (a run may not delete > ½ of the tracked items once more than 10 are affected) |

Resolve one conflict without touching anything else:

```sh
gdrive-sync sync --only docs/draft.docx --on-conflict remote
```

### `watch`

```sh
gdrive-sync watch                    # two-way, local events + Drive check every 60 s
gdrive-sync watch --mode push --interval 0
gdrive-sync watch --poll             # for /mnt/c in WSL, NFS, SMB… (no inotify there)
```

Runs one sync at start, then again `--debounce` seconds (default 2) after local changes stop, and every `--interval` seconds. Stop it with Ctrl+C. To run it as a service, see [running in the background](#running-in-the-background).

## Utilities

| Command | Purpose |
| --- | --- |
| `fetch PATH -o FILE` | Download the Drive version of `PATH`, e.g. `gdrive-sync fetch notes.md -o /tmp/n.md && diff notes.md /tmp/n.md` |
| `open [PATH] [--print]` | Open the linked folder (or a synced file) in Drive; `--print` only prints the URL |
| `ignore init` | Write a commented `.gdriveignore` template |
| `ignore check PATH` | Exit 0 if ignored, 1 if synced |
| `doctor` | Show the config dir, whether a client and tokens exist, the account, and the linked folder |

## `.gdriveignore`

Same syntax as `.gitignore`, read from the root of the linked folder only. Ignored paths are never uploaded, downloaded or deleted. Built-in defaults:

```text
.git/ .hg/ .svn/ node_modules/ __pycache__/ .venv/ target/
.DS_Store Thumbs.db desktop.ini ~$* *.swp *.swx *~
```

Re-include a default with `!pattern`, e.g. `!target/`. The tool's own files (`.gdrive-sync.json`, `.gdrive-sync.lock`, `.gdrive-sync-trash/`) are always excluded.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Error (network, API, I/O…) |
| 2 | Finished, but some items failed or conflicts were left unresolved |
| 3 | Setup needed: not signed in, no OAuth client, or folder not linked |

## JSON output

With `--json`, stdout carries only JSON lines. Each has a `type`:

| `type` | Fields | When |
| --- | --- | --- |
| `scanning` | `dir` | sync starts |
| `warning` | `message` | duplicate names in Drive, skipped Google Docs… |
| `planned` | `actions[]` | after planning |
| `action_started` / `action_done` | `action` | per item |
| `action_failed` | `action`, `error` | per failed item |
| `finished` | `summary` | end of sync |
| `status` | `dir`, `remote_id`, `last_sync`, `actions[]` | `status` |
| `auth_url` | `url` | sign-in needs the browser |
| `signed_in` / `signed_out` | `account` | auth commands |
| `initialised` | `dir`, `remote_id`, `url` | `init` |
| `fetched`, `url`, `created`, `watching`, `doctor`, `ignore_check` | … | respective commands |
| `error` | `message`, `code` | fatal error (also sets the exit code) |

An `action` is `{"kind": "upload", "path": "a/b.txt", "remote_id": "…", "detail": "…"}`. Possible `kind` values:
- `create_remote_folder`, `upload`, `update`, `trash_remote`
- `create_local_folder`, `download`, `delete_local`
- `save_conflict_copy`, `conflict`

Example: count pending uploads in a script.

```sh
gdrive-sync --json status | jq '[.actions[]? | select(.kind=="upload" or .kind=="update")] | length'
```

## Running in the background

**systemd (Linux)**: `~/.config/systemd/user/gdrive-sync-notes.service`

```ini
[Unit]
Description=gdrive-sync watch ~/notes

[Service]
ExecStart=%h/.cargo/bin/gdrive-sync watch %h/notes --interval 120
Restart=on-failure

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now gdrive-sync-notes
journalctl --user -u gdrive-sync-notes -f
```

**cron** (periodic, no daemon): `*/15 * * * * cd ~/notes && ~/.cargo/bin/gdrive-sync sync >> ~/.cache/gdrive-sync.log 2>&1`

**macOS launchd / Windows Task Scheduler**: run `gdrive-sync watch <dir>` at login the same way.
