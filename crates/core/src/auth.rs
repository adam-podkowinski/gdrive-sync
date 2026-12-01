//! Google OAuth (installed-app loopback flow) and Drive client construction.

use crate::config::{self, ClientCredentials};
use crate::drive::{DriveRemote, Hub};
use crate::error::{Error, Result};
use google_drive3::oauth2::authenticator_delegate::InstalledFlowDelegate;
use google_drive3::oauth2::{self, ApplicationSecret, InstalledFlowReturnMethod};
use google_drive3::{hyper, hyper_rustls, DriveHub};
use std::fs;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Full Drive access is needed to see files added to the synced folder from
/// other devices or by collaborators (the narrower `drive.file` scope only
/// sees files this app created).
pub const SCOPES: &[&str] = &["https://www.googleapis.com/auth/drive"];

/// Called with the consent URL. UIs should show it (the CLI prints it; the
/// VS Code extension offers an "Open" button) because opening a browser
/// automatically fails on headless machines, SSH and some WSL setups.
pub type UrlCallback = Arc<dyn Fn(&str) + Send + Sync>;

struct Delegate {
    on_url: UrlCallback,
    open_browser: bool,
    interactive: bool,
}

impl InstalledFlowDelegate for Delegate {
    fn present_user_url<'a>(
        &'a self,
        url: &'a str,
        _need_code: bool,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<String, String>> + Send + 'a>> {
        if !self.interactive {
            return Box::pin(async { Err("sign-in required".to_string()) });
        }
        (self.on_url)(url);
        if self.open_browser {
            let _ = webbrowser::open(url);
        }
        // With the loopback redirect the code arrives on the local HTTP server.
        Box::pin(async { Ok(String::new()) })
    }
}

#[derive(Clone)]
pub struct LoginOptions {
    pub credentials: Option<ClientCredentials>,
    pub open_browser: bool,
    pub on_url: UrlCallback,
}

impl Default for LoginOptions {
    fn default() -> Self {
        Self {
            credentials: None,
            open_browser: true,
            on_url: Arc::new(|url| eprintln!("Open this URL to sign in to Google Drive:\n  {url}")),
        }
    }
}

pub fn is_signed_in() -> bool {
    config::migrate_legacy_tokens();
    config::tokens_path().is_file()
}

/// Interactive sign-in: opens the Google consent page and caches tokens.
pub async fn login(opts: LoginOptions) -> Result<DriveRemote> {
    connect(opts, true).await
}

/// Uses cached tokens only; fails with [`Error::NotSignedIn`] instead of prompting.
pub async fn connect_cached(opts: LoginOptions) -> Result<DriveRemote> {
    if !is_signed_in() {
        return Err(Error::NotSignedIn);
    }
    connect(opts, false).await
}

pub fn logout() -> Result<()> {
    // With an overridden config dir, the default account stays signed in.
    let legacy = match std::env::var_os(config::CONFIG_DIR_ENV) {
        Some(_) => None,
        None => config::legacy_tokens_path(),
    };
    for p in std::iter::once(config::tokens_path()).chain(legacy) {
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(&p)(e)),
        }
    }
    Ok(())
}

async fn connect(opts: LoginOptions, interactive: bool) -> Result<DriveRemote> {
    config::migrate_legacy_tokens();
    let creds = ClientCredentials::resolve(opts.credentials.clone())?;
    config::ensure_config_dir()?;
    let secret = ApplicationSecret {
        client_id: creds.client_id,
        client_secret: creds.client_secret,
        token_uri: "https://oauth2.googleapis.com/token".into(),
        auth_uri: "https://accounts.google.com/o/oauth2/auth".into(),
        redirect_uris: vec!["http://localhost".into()],
        auth_provider_x509_cert_url: Some("https://www.googleapis.com/oauth2/v1/certs".into()),
        ..Default::default()
    };
    let tokens = config::tokens_path();
    let auth = oauth2::InstalledFlowAuthenticator::builder(
        secret,
        InstalledFlowReturnMethod::HTTPRedirect,
    )
    .flow_delegate(Box::new(Delegate {
        on_url: if interactive {
            opts.on_url.clone()
        } else {
            Arc::new(|_| {})
        },
        open_browser: interactive && opts.open_browser,
        interactive,
    }))
    .persist_tokens_to_disk(&tokens)
    .build()
    .await
    .map_err(|e| Error::Auth(e.to_string()))?;

    let token = if interactive {
        auth.token(SCOPES)
            .await
            .map_err(|e| Error::Auth(e.to_string()))?
    } else {
        // Without a cached refresh token this would start a browser flow; bail out instead.
        match tokio::time::timeout(std::time::Duration::from_secs(30), auth.token(SCOPES)).await {
            Ok(Ok(t)) => t,
            Ok(Err(e)) => {
                return Err(Error::Auth(format!(
                    "{e} — run `gdrive-sync auth login` again"
                )))
            }
            Err(_) => return Err(Error::NotSignedIn),
        }
    };
    let _ = token;
    config::restrict_permissions(&tokens);

    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|e| Error::Other(format!("cannot load system TLS certificates: {e}")))?
        .https_or_http()
        .enable_http1()
        .build();
    let hub: Hub = DriveHub::new(hyper::Client::builder().build(connector), auth);
    Ok(DriveRemote::new(hub))
}
