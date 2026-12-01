# How syncing works

## The pieces

```text
local folder ──scan──▶ ┌─────────┐ ◀──list── Drive folder
                       │ planner │
.gdrive-sync.json ───▶ └─────────┘ ──▶ actions ──▶ executor ──▶ updated state
   (the "base")
```

- **Local scan.** Walks the folder, skipping `.gdriveignore` matches and symlinks. For each file it records size and modification time.
- **Remote listing.** Lists the linked Drive folder recursively. For each file it records the id, MD5 checksum, size, modified time and MIME type.
- **Base.** `.gdrive-sync.json` stores, for every path synced last time, the Drive id plus the local and remote fingerprints at that moment.

## Change detection

For every path, each side is classified as *absent*, *new*, *unchanged*, *changed* or *deleted* relative to the base.

- **Local:** a file whose size and mtime match the base is unchanged, and isn't read at all. Otherwise its MD5 is computed and compared with the base. Touching a file without editing it therefore causes no upload.
- **Drive:** the file's `md5Checksum` is compared with the one recorded at the last sync. A different Drive id at the same path (deleted and re-created) counts as a change.

## Decisions

| Local \ Drive | unchanged | new / changed | deleted |
| --- | --- | --- | --- |
| **unchanged** | nothing | download | delete local (to trash dir) |
| **new / changed** | upload | conflict, unless identical | upload (re-create) |
| **deleted** | trash in Drive | download (re-create) | forget |

Rules of thumb:
- An edit beats a deletion: nothing you changed is ever lost to a delete on the other side.
- Two identical new files (for example the same photo added on both sides) are just recorded, not transferred.
- Deleting a folder deletes its contents in one call. A folder is *not* deleted unless everything in it is being deleted too. Ignored files, Google Docs, symlinks or edits from the other side keep it alive, and it is re-created on the side that lost it.
- `push` and `pull` keep only the actions going their direction. In `push`, local is the truth, so files that disappeared from Drive are uploaded again.

## Conflicts

A conflict means the file changed on both sides since the last sync and the contents differ. The policy decides:

| Policy | Result |
| --- | --- |
| `skip` (default) | Nothing happens; the path is reported. Decide later. |
| `local` | Drive is overwritten. The previous Drive content is still in Drive's *Manage versions*. |
| `remote` | The local file is overwritten. |
| `both` | Drive's version is saved locally as `name (conflict YYYY-MM-DD HHMMSS).ext`, local is uploaded, and the copy is uploaded on the next sync. Both versions end up everywhere. |

In VS Code, click a conflict to see a diff, then pick a resolution.

## Deletions are recoverable

- Locally deleted → the Drive file goes to the **Drive trash**, recoverable for 30 days.
- Deleted in Drive → the local file is **moved** to `.gdrive-sync-trash/<timestamp>/<path>` inside the folder. Empty that directory whenever you like.
- A run that would delete more than half of the tracked items (when more than 10) stops with an error. That usually means a wrong folder or a failed mount. Use `--allow-mass-delete` if it is intended.
- If the linked Drive folder itself was deleted or trashed, sync refuses to run rather than "mirror" an empty folder. Restore the folder, or `init --force` to create a new one.

## Robustness

- **Atomic state.** The state file is written to a temporary file and renamed into place. It is also saved every 25 actions, so an interrupted sync resumes where it stopped.
- **Atomic downloads.** Downloads go to `.<name>.gdrive-sync-part` and are renamed only when complete, so a dropped connection never truncates your file.
- **Edits during upload.** The size and mtime recorded for an upload are captured *before* uploading, so an edit made during the upload is detected next time.
- **Locking.** `.gdrive-sync.lock` prevents two runs on the same folder (for example `watch` plus a manual sync). Locks older than an hour are treated as stale.
- **Folder lookup.** Folders are looked up by name **within their parent** only. Version 0.1 searched the whole Drive by name and could pick an unrelated folder.

## Limitations

- **Google Docs/Sheets/Slides** have no file content, so they're skipped with a warning. Export them from Drive if you need local copies.
- **Duplicate names.** Drive allows several items with the same name in one folder; the local filesystem doesn't. Only the first is synced, and a warning names the path.
- **Renames** are seen as delete + create. Content is re-uploaded, and Drive's version history for the old name is not carried over.
- Names containing `/` or `\` in Drive are skipped.
- Symlinks are not followed, and nothing is written through them.
- A file on one side and a folder of the same name on the other is always a conflict. Rename one.

## Upgrading from 0.1

The 0.1 state format (absolute paths, no checksums) is converted automatically on first use. Because 0.1 stored no checksums, the first sync compares contents: identical files are just recorded, and files that differ are reported as conflicts. Cached tokens from `~/.config/google_tokens` are copied to the new config directory, so you stay signed in. 0.1 requested a slightly different scope set, so Google may ask you to approve access once more.
