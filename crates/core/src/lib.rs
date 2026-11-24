//! Sync engine shared by the gdrive-sync CLI, desktop app and VS Code extension.
//!
//! A directory is linked to a Google Drive folder with [`engine::init`], then
//! kept in step with [`engine::sync`] (push, pull or two-way). The planner does
//! a three-way comparison against the last-synced state, so edits on one side
//! are never silently overwritten by the other: concurrent edits become
//! conflicts resolved by a [`plan::ConflictPolicy`].

pub mod auth;
pub mod config;
pub mod drive;
pub mod engine;
pub mod error;
pub mod local;
pub mod plan;
pub mod remote;
pub mod state;

pub use engine::{Event, InitOptions, Summary, SyncOptions};
pub use error::{Error, Result};
pub use plan::{Action, ActionKind, ConflictPolicy, Mode};
pub use remote::Remote;
