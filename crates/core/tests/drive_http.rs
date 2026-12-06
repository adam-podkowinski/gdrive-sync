//! Runs the real Drive client against a local mock HTTP server.

use gdrive_sync_core::drive::DriveRemote;
use gdrive_sync_core::Remote;
use google_drive3::client::auth::GetToken;
use google_drive3::{hyper, hyper_rustls, DriveHub};
use std::future::Future;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<String>>>;
type BoxError = Box<dyn std::error::Error + Send + Sync>;
type Token<'a> = Pin<Box<dyn Future<Output = Result<Option<String>, BoxError>> + Send + 'a>>;

/// Like the real authenticator with a cached token for the full scope only.
#[derive(Clone)]
struct FullScopeOnly;

impl GetToken for FullScopeOnly {
    fn get_token<'a>(&'a self, scopes: &'a [&str]) -> Token<'a> {
        Box::pin(async move {
            if scopes == ["https://www.googleapis.com/auth/drive"] {
                Ok(Some("tok".into()))
            } else {
                Err(format!("unexpected scopes {scopes:?}").into())
            }
        })
    }
}

const FILE: &str = r#"{"id":"F1","name":"a.txt","mimeType":"text/plain","size":"5","md5Checksum":"m","trashed":false}"#;

/// Reads one request including its body; returns the request line.
fn read_request(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len: usize = head
                .lines()
                .filter_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length:")
                        .map(str::to_string)
                })
                .find_map(|v| v.trim().parse().ok())
                .unwrap_or(0);
            while buf.len() < i + 4 + len {
                let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
                buf.extend_from_slice(&chunk[..n]);
            }
            return head.lines().next().map(str::to_string);
        }
        let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn respond(line: &str, base: &str) -> (&'static str, String, String) {
    let ok = |body: &str| ("200 OK", String::new(), body.to_string());
    if line.contains("/missing") {
        let body = r#"{"error":{"code":404,"message":"File not found"}}"#;
        return ("404 Not Found", String::new(), body.into());
    }
    if line.contains("uploadType=resumable") {
        let location = format!("Location: {base}session\r\n");
        return ("200 OK", location, "{}".into());
    }
    if line.contains("alt=media") {
        return ok("hello");
    }
    if line.contains("/about") {
        return ok(r#"{"user":{"emailAddress":"a@example.com"}}"#);
    }
    if line.starts_with("GET") && line.contains("/files?") {
        if line.contains("pageToken=p2") {
            return ok(&format!(
                r#"{{"files":[{}]}}"#,
                FILE.replace("a.txt", "b.txt")
            ));
        }
        let evil = FILE.replace("a.txt", r"..\\evil");
        return ok(&format!(
            r#"{{"nextPageToken":"p2","files":[{FILE},{evil}]}}"#
        ));
    }
    if line.contains("/folder?") {
        return ok(r#"{"id":"folder","mimeType":"application/vnd.google-apps.folder"}"#);
    }
    ok(FILE)
}

fn serve(log: Log) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let own = base.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let (mut s, log, own) = (s.unwrap(), log.clone(), own.clone());
            std::thread::spawn(move || {
                let Some(line) = read_request(&mut s) else {
                    return;
                };
                let (status, extra, body) = respond(&line, &own);
                log.lock().unwrap().push(line);
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    base
}

#[tokio::test]
async fn real_client_speaks_drive() {
    let log = Log::default();
    let base = serve(log.clone());
    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_native_roots()
        .unwrap()
        .https_or_http()
        .enable_http1()
        .build();
    let mut hub = DriveHub::new(hyper::Client::builder().build(connector), FullScopeOnly);
    hub.base_url(format!("{base}drive/v3/"));
    hub.root_url(base);
    let r = DriveRemote::new(hub);
    let tmp = tempfile::tempdir().unwrap();

    assert_eq!(r.whoami().await.unwrap(), "a@example.com");
    assert!(r.folder_exists("folder").await.unwrap());
    assert!(!r.folder_exists("missing").await.unwrap());
    let tree = r.list_tree("folder").await.unwrap();
    let names: Vec<_> = tree.entries.keys().cloned().collect();
    assert_eq!(names, ["a.txt", "b.txt"]);
    assert_eq!(tree.warnings.len(), 1);

    let out = tmp.path().join("out");
    r.download("F1", &out).await.unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"hello");
    let missing = tmp.path().join("no");
    assert!(r.download("missing", &missing).await.is_err());

    r.create_folder("n", "folder").await.unwrap();
    r.upload("a.txt", "folder", &out).await.unwrap();
    r.update("F1", &out).await.unwrap();
    let empty = tmp.path().join("empty");
    std::fs::write(&empty, "").unwrap();
    r.upload("empty", "folder", &empty).await.unwrap();
    let big = tmp.path().join("big");
    std::fs::write(&big, vec![1u8; 6 << 20]).unwrap();
    r.upload("big", "folder", &big).await.unwrap();
    r.update("F1", &big).await.unwrap();
    r.trash("F1").await.unwrap();

    let log = log.lock().unwrap();
    assert!(
        log.iter().any(|l| l.contains("/session")),
        "resumable upload used: {log:#?}"
    );
}
