use std::path::{Path, PathBuf};

/// Every error the sync engine can return. Messages are written for end users:
/// they are shown verbatim by the CLI, the desktop app and the VS Code extension.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not signed in to Google Drive — run `gdrive-sync auth login` first")]
    NotSignedIn,

    #[error("no OAuth client credentials found: {0}")]
    MissingCredentials(String),

    #[error("authentication failed: {0}")]
    Auth(String),

    #[error("Google Drive API error: {0}")]
    Drive(String),

    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("sync state file {path} is unreadable: {msg}")]
    State { path: PathBuf, msg: String },

    #[error("{0} is not set up for syncing yet — run `gdrive-sync init` in it first")]
    NotInitialised(PathBuf),

    #[error("another gdrive-sync run is already working on {0} (remove {0}/.gdrive-sync.lock if it crashed)")]
    Locked(PathBuf),

    #[error("the remote folder for this directory no longer exists or is in the Drive trash — restore it, or run `gdrive-sync init --force` to create a new one")]
    RemoteRootMissing,

    #[error("refusing to delete {count} of {total} tracked items in one run (pass --allow-mass-delete if this is intended)")]
    MassDelete { count: usize, total: usize },

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn io(path: impl AsRef<Path>) -> impl FnOnce(std::io::Error) -> Error {
        let path = path.as_ref().to_path_buf();
        move |source| Error::Io { path, source }
    }
}

impl From<google_drive3::Error> for Error {
    fn from(e: google_drive3::Error) -> Self {
        Error::Drive(e.to_string())
    }
}
