# Creating a Google OAuth client for GDrive Sync

GDrive Sync talks to the Google Drive API as **you**. Google only lets an app do that through an *OAuth client* registered in a Google Cloud project. You create your own client, so no third party ever sees your tokens. It's free and needs no billing account.

You only do this once. The same client works for the CLI, the VS Code extension and the desktop app, on all your machines.

## 1. Create (or choose) a project

1. Go to <https://console.cloud.google.com/> and sign in with the Google account whose Drive you want to sync. A different account works too; see step 3.
2. Click the project picker at the top → **New project**. Name it, for example, `gdrive-sync`, then **Create**. Make sure it's selected afterwards.

## 2. Enable the Google Drive API

**APIs & Services → Library** → search **Google Drive API** → **Enable**.

If you skip this, sign-in still works, but every sync fails with `Google Drive API has not been used in project … or it is disabled`.

## 3. Configure the OAuth consent screen

**APIs & Services → OAuth consent screen**. In newer consoles this is called **Google Auth Platform → Branding / Audience**.

| Field | Value |
| --- | --- |
| User type | **External** (choose *Internal* only for a Google Workspace org where everyone is in that org) |
| App name | `GDrive Sync` (anything) |
| User support email / developer contact | your email |
| Scopes | You can skip adding scopes here. The app requests `https://www.googleapis.com/auth/drive` at sign-in. |
| **Test users** | **Add every Google account that will sign in**, including your own. Without this you get `Error 403: access_denied`. |

### Testing vs. In production

- **Testing** (default): only listed test users can sign in. **Refresh tokens expire after 7 days**, so you need `gdrive-sync auth login` again weekly.
- **In production** (*Publish app* button): any account can sign in, tokens don't expire weekly. Google shows a "Google hasn't verified this app" screen. For a personal client that's expected: click **Advanced → Go to GDrive Sync (unsafe)**. Verification is only needed if you distribute the client to other people.

For personal use, publishing is the more convenient choice.

## 4. Create the OAuth client ID

**APIs & Services → Credentials → + Create credentials → OAuth client ID**

- **Application type: Desktop app**. This matters: "Web application" clients reject the `http://127.0.0.1:<port>` redirect that GDrive Sync uses.
- Name: anything.
- **Create**, then **Download JSON**. You get a file like `client_secret_1234-abc.apps.googleusercontent.com.json`.

## 5. Give the client to GDrive Sync

Choose one:

```sh
# Recommended: imports the file into the gdrive-sync config dir (permissions 0600)
gdrive-sync auth login --client-secret-file ~/Downloads/client_secret_*.json
```

```sh
# Or environment variables (also read by the desktop app; a .env file in src-tauri/ works in dev)
export GDRIVE_SYNC_CLIENT_ID=1234-abc.apps.googleusercontent.com
export GDRIVE_SYNC_CLIENT_SECRET=GOCSPX-...
gdrive-sync auth login
```

- **VS Code:** *GDrive Sync: Sign In to Google Drive* asks for the JSON file if no client is configured yet.
- **Desktop app:** *Choose client_secret.json…* on the first screen.

> Is the "client secret" secret? For desktop apps Google treats it as not confidential, because it ships inside apps. Still, don't publish it: anyone holding it can make sign-in requests that show *your* app name.

## Where things are stored

| File | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Config dir | `~/.config/gdrive-sync/` | `~/Library/Application Support/gdrive-sync/` | `%APPDATA%\gdrive-sync\` |
| Imported client | `<config>/client_secret.json` | ″ | ″ |
| Cached tokens (**keep private**) | `<config>/tokens.json` | ″ | ″ |

Set `GDRIVE_SYNC_CONFIG_DIR` to use another location, for example to keep two Google accounts apart. `gdrive-sync doctor` prints the paths in use.

## Revoking access

- On this machine: `gdrive-sync auth logout`.
- Everywhere: <https://myaccount.google.com/permissions> → your app → **Remove access**.
