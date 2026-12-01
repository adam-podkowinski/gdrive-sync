# Troubleshooting

Start with:

```sh
gdrive-sync doctor
```

It checks the OAuth client, sign-in and linked folder, and prints where files live. In VS Code: *GDrive Sync: Check Setup (doctor)* and *GDrive Sync: Show Log*. The log contains every CLI call and its JSON output.

## Sign-in

### `Error 403: access_denied` / "app has not completed the Google verification process"
Your consent screen is in *Testing* and the account isn't a test user. Add it under **OAuth consent screen → Test users**, or publish the app. See [google-cloud-setup.md](google-cloud-setup.md#3-configure-the-oauth-consent-screen).

### `Error 400: redirect_uri_mismatch`
The OAuth client isn't of type **Desktop app**. Create a new client of that type and log in again with its JSON.

### "Google hasn't verified this app"
Expected for your own client. Click **Advanced → Go to … (unsafe)**.

### Have to sign in again every week / `invalid_grant`
Testing-mode refresh tokens expire after 7 days. Publish the consent screen (**Publish app**), then run `gdrive-sync auth login` once more.

### Signing in on a headless machine
`gdrive-sync auth login --no-browser` prints the URL. After you approve, Google redirects your browser to `http://127.0.0.1:<port>/…`, which must reach the machine running the CLI:

- **WSL 2**: open the URL in your Windows browser. `localhost` forwarding to WSL is on by default.
- **SSH**: forward the port the URL mentions, e.g. `ssh -L 41656:127.0.0.1:41656 server`, then open the URL locally.
- **Alternative**: sign in on a desktop and copy `tokens.json` and `client_secret.json` from the config directory to the same place on the server (permissions `600`).

In VS Code (including Remote-SSH/WSL), the sign-in notification has **Open** and **Copy URL** buttons. VS Code forwards the port automatically.

### `no OAuth client credentials found`
Run `gdrive-sync auth login --client-secret-file <file.json>`, or set `GDRIVE_SYNC_CLIENT_ID`/`GDRIVE_SYNC_CLIENT_SECRET`.

## Syncing

### `Google Drive API has not been used in project … or it is disabled`
Enable the Drive API in the same Cloud project as the OAuth client, then wait a minute.

### `… is not set up for syncing yet — run gdrive-sync init`
The folder (or any parent) has no `.gdrive-sync.json`. Run `gdrive-sync init` in it.

### `the remote folder for this directory no longer exists or is in the Drive trash`
Restore the folder from the Drive trash, or run `gdrive-sync init --force`. This creates or reuses `GDrive Sync/<name>`, and the next sync merges.

### `refusing to delete N of M tracked items`
More than half of the tracked files would be deleted. Check that you're in the right folder and that it isn't an unmounted drive. If it's intended: `--allow-mass-delete`.

### `another gdrive-sync run is already working on …`
A `watch` or the VS Code extension is syncing the same folder. Wait for it to finish. If a process crashed, delete `.gdrive-sync.lock` (it's also ignored automatically after an hour).

### A file keeps showing as a conflict
It really did change on both sides. Look at both versions (`gdrive-sync fetch PATH -o /tmp/x`, or *Compare with Drive Version* in VS Code), then pick a side:
`gdrive-sync sync --only PATH --on-conflict local|remote|both`.

### "Drive has several items named …"
Drive allows duplicate names in one folder; your filesystem doesn't. Rename or delete the extras in Drive.

### Google Docs aren't downloaded
By design: they have no file content. Use *File → Download* in Docs, or Google Takeout.

### `watch` doesn't react to changes (WSL `/mnt/c`, network shares, Docker volumes)
Those filesystems don't deliver change events. Use `gdrive-sync watch --poll`.

## VS Code

### "The gdrive-sync CLI was not found"
Install it (`cargo install --path crates/cli`) and make sure `~/.cargo/bin` is on the `PATH` VS Code sees. Restart VS Code after changing `PATH`. You can also set `gdriveSync.cliPath` to the full path.

### The status bar item doesn't appear
It only shows when a workspace folder contains `.gdrive-sync.json`. Run *GDrive Sync: Link Folder to Google Drive…*.

## Reporting a bug

Include:
- the output of `gdrive-sync doctor`
- the failing command with `--json`
- your OS

Remove any tokens before sharing; `doctor` never prints them.
