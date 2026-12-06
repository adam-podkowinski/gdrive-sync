//! Where gdrive-sync keeps its per-user files, and how OAuth client
//! credentials are discovered.

use crate::error::{Error, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Env var that overrides the per-user config directory (useful for tests and
/// for keeping several Google accounts apart).
pub const CONFIG_DIR_ENV: &str = "GDRIVE_SYNC_CONFIG_DIR";

/// `~/.config/gdrive-sync` on Linux, `~/Library/Application Support/gdrive-sync`
/// on macOS, `%APPDATA%\gdrive-sync` on Windows.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV) {
        return PathBuf::from(dir);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("gdrive-sync")
}

/// Cached OAuth tokens. Treat this file like a password.
pub fn tokens_path() -> PathBuf {
    config_dir().join("tokens.json")
}

/// OAuth client secret imported with `gdrive-sync auth login --client-secret-file`.
pub fn client_secret_path() -> PathBuf {
    config_dir().join("client_secret.json")
}

/// Token file used by gdrive-sync <= 0.1 (`~/.config/google_tokens`).
pub fn legacy_tokens_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".config").join("google_tokens"))
}

/// Copies tokens from the pre-0.2 location so existing users stay signed in.
pub fn migrate_legacy_tokens() {
    let new = tokens_path();
    // An overridden config dir is a separate account: never import the default one.
    if new.exists() || std::env::var_os(CONFIG_DIR_ENV).is_some() {
        return;
    }
    if let Some(old) = legacy_tokens_path() {
        if old.is_file() && ensure_config_dir().is_ok() && fs::copy(&old, &new).is_ok() {
            restrict_permissions(&new);
        }
    }
}

pub fn ensure_config_dir() -> Result<PathBuf> {
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
    // Owner-only, unless the user chose the directory themselves (it may be shared).
    #[cfg(unix)]
    if std::env::var_os(CONFIG_DIR_ENV).is_none() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Makes a secret file readable by the owner only (no-op on Windows).
pub fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A Google Cloud "Desktop app" OAuth client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientCredentials {
    pub client_id: String,
    pub client_secret: String,
}

impl ClientCredentials {
    pub fn new(id: impl Into<String>, secret: impl Into<String>) -> Option<Self> {
        let (client_id, client_secret) = (id.into(), secret.into());
        if client_id.trim().is_empty() || client_secret.trim().is_empty() {
            None
        } else {
            Some(Self {
                client_id: client_id.trim().to_string(),
                client_secret: client_secret.trim().to_string(),
            })
        }
    }

    /// Parses the JSON file downloaded from the Google Cloud console.
    pub fn from_secret_json(bytes: &[u8]) -> Result<Self> {
        let secret = google_drive3::oauth2::parse_application_secret(bytes).map_err(|e| {
            Error::MissingCredentials(format!(
                "not a valid OAuth client secret file ({e}); download it from Google Cloud console → APIs & Services → Credentials"
            ))
        })?;
        Self::new(secret.client_id, secret.client_secret).ok_or_else(|| {
            Error::MissingCredentials(
                "client secret file has an empty client_id or client_secret".into(),
            )
        })
    }

    /// Resolution order: explicit values → `GDRIVE_SYNC_CLIENT_ID`/`GDRIVE_SYNC_CLIENT_SECRET`
    /// → legacy `CLIENT_ID`/`CLIENT_SECRET` → imported `client_secret.json`.
    pub fn resolve(explicit: Option<ClientCredentials>) -> Result<Self> {
        if let Some(c) = explicit {
            return Ok(c);
        }
        for (id, secret) in [
            ("GDRIVE_SYNC_CLIENT_ID", "GDRIVE_SYNC_CLIENT_SECRET"),
            ("CLIENT_ID", "CLIENT_SECRET"),
        ] {
            if let (Ok(i), Ok(s)) = (std::env::var(id), std::env::var(secret)) {
                if let Some(c) = Self::new(i, s) {
                    return Ok(c);
                }
            }
        }
        let path = client_secret_path();
        if path.is_file() {
            let bytes = fs::read(&path).map_err(Error::io(&path))?;
            return Self::from_secret_json(&bytes);
        }
        Err(Error::MissingCredentials(
            "pass --client-secret-file <client_secret.json> (or set GDRIVE_SYNC_CLIENT_ID and GDRIVE_SYNC_CLIENT_SECRET). See docs/google-cloud-setup.md".into(),
        ))
    }

    /// Validates and stores a downloaded client secret file in the config dir.
    pub fn import_secret_file(file: &Path) -> Result<Self> {
        let bytes = fs::read(file).map_err(Error::io(file))?;
        let creds = Self::from_secret_json(&bytes)?;
        ensure_config_dir()?;
        let dest = client_secret_path();
        fs::write(&dest, &bytes).map_err(Error::io(&dest))?;
        restrict_permissions(&dest);
        Ok(creds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_client_secret() {
        let json = br#"{"installed":{"client_id":"abc.apps.googleusercontent.com","client_secret":"shh",
            "auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token",
            "redirect_uris":["http://localhost"]}}"#;
        let c = ClientCredentials::from_secret_json(json).unwrap();
        assert_eq!(c.client_id, "abc.apps.googleusercontent.com");
        assert_eq!(c.client_secret, "shh");
    }

    #[test]
    fn rejects_garbage_and_blank_values() {
        assert!(ClientCredentials::from_secret_json(b"{}").is_err());
        assert!(ClientCredentials::new(" ", "x").is_none());
    }
}
