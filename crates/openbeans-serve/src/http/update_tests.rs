use std::{
    io::{Read, Write},
    net::{Shutdown, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use openbeans_update::Binary;
use serde_json::{Value, json};

use crate::{ServeConfig, Server};

const CHECK: &str = "/books/api/update/check";
const ACTION: (&str, &str) = ("X-OpenBeans-Action", "check-update");
const BEARER: (&str, &str) = ("Authorization", "Bearer fixture-token");
const REPO: &str = "fixture/openbeans";
const RELEASE_PATH: &str = "/repos/fixture/openbeans/releases/latest";

struct Upstream {
    http: Arc<tiny_http::Server>,
    worker: Option<JoinHandle<()>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Upstream {
    fn new(responses: impl IntoIterator<Item = (u16, Value)> + Send + 'static) -> Self {
        let http = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let worker = thread::spawn({
            let http = Arc::clone(&http);
            let requests = Arc::clone(&requests);
            move || {
                let mut responses = responses.into_iter();
                while let Ok(req) = http.recv() {
                    requests.lock().unwrap().push(req.url().to_owned());
                    let (status, body) = responses.next().unwrap_or((500, Value::Null));
                    let response = tiny_http::Response::from_string(body.to_string())
                        .with_status_code(status)
                        .with_header(super::make_header("Content-Type", "application/json"));
                    let _ = req.respond(response);
                }
            }
        });
        Self {
            http,
            worker: Some(worker),
            requests,
        }
    }

    fn server(&self, dir: &tempfile::TempDir) -> Server {
        self.server_for(dir, Binary::Cli)
    }

    fn server_for(&self, dir: &tempfile::TempDir, binary: Binary) -> Server {
        let ledger = dir.path().join("main.bean");
        std::fs::write(&ledger, "option \"operating_currency\" \"USD\"\n").unwrap();
        let config = ServeConfig {
            ledger,
            bind: "127.0.0.1:0".to_owned(),
            token: Some("fixture-token".to_owned()),
            base_path: "/books".to_owned(),
            read_only: true,
            watch: false,
            ..ServeConfig::default()
        };
        Server::start_with_router(config, binary, |router| {
            router.update_source = Some((REPO, format!("http://{}", self.http.server_addr())));
        })
        .unwrap()
    }

    fn check_requests(&self, expected: &[&str]) {
        assert_eq!(self.requests.lock().unwrap().as_slice(), expected);
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.http.unblock();
        self.worker.take().unwrap().join().unwrap();
    }
}

struct Response {
    headers: String,
    body: String,
}

impl Response {
    fn check(&self, expected: u16) {
        let status: u16 = self
            .headers
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(status, expected, "{}", self.body);
    }

    fn header(&self, name: &str) -> &str {
        self.headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map_or("", |(_, value)| value.trim())
    }

    fn json(&self, expected: u16) -> Value {
        self.check(expected);
        assert!(self.header("Content-Type").starts_with("application/json"));
        serde_json::from_str(&self.body).unwrap()
    }
}

fn request(
    server: &Server,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Response {
    let addr = server.addr();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len(),
    )
    .unwrap();
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n").unwrap();
    }
    write!(stream, "\r\n{body}").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    Response {
        headers: headers.to_owned(),
        body: body.to_owned(),
    }
}

fn release(version: &str, published_at: Option<&str>, notes: &str) -> Value {
    json!({
        "tag_name": format!("v{version}"),
        "html_url": format!("https://github.com/{REPO}/releases/tag/v{version}"),
        "published_at": published_at,
        "body": notes,
        "assets": [],
    })
}

#[test]
fn update_check_is_opt_in_authenticated_and_read_only() {
    let version = "999.1.2";
    let published_at = "2026-01-01T00:00:00Z";
    let notes = "A release note with <b>literal text</b>.";
    let upstream = Upstream::new([(200, release(version, Some(published_at), notes))]);
    let dir = tempfile::tempdir().unwrap();
    let server = upstream.server(&dir);

    request(&server, "GET", "/books/", &[], "").check(200);
    request(&server, "GET", "/books/views.js", &[], "").check(200);
    let health = request(&server, "GET", "/books/api/health", &[BEARER], "").json(200);
    assert_eq!(health["read_only"], true);
    request(&server, "GET", "/books/api/ledger", &[BEARER], "").check(200);
    request(&server, "GET", CHECK, &[ACTION], "").check(401);
    upstream.check_requests(&[]);

    let origin = format!("http://{}", server.addr());
    let login = request(
        &server,
        "POST",
        "/books/api/auth/login",
        &[("Content-Type", "application/json"), ("Origin", &origin)],
        r#"{"token":"fixture-token"}"#,
    );
    login.check(200);
    let cookie = (
        "Cookie",
        login.header("Set-Cookie").split(';').next().unwrap(),
    );
    let rejected = request(&server, "GET", CHECK, &[cookie], "");
    assert_eq!(
        rejected.json(403)["error"],
        "Send X-OpenBeans-Action: check-update"
    );
    for method in ["HEAD", "OPTIONS", "POST"] {
        let response = request(&server, method, CHECK, &[cookie, ACTION], "");
        response.check(405);
        assert_eq!(response.header("Allow"), "GET");
        if method == "HEAD" {
            assert!(response.body.is_empty());
        }
    }
    for extra in [
        ("Origin", "https://example.com"),
        ("Sec-Fetch-Site", "cross-site"),
        ("Sec-Fetch-Site", "same-site"),
        ("Sec-Fetch-Mode", "navigate"),
        ("Sec-Fetch-Dest", "image"),
        ("Sec-Purpose", "prefetch;prerender"),
        ("Purpose", "prefetch"),
    ] {
        request(&server, "GET", CHECK, &[cookie, ACTION, extra], "").check(403);
        request(&server, "GET", CHECK, &[BEARER, extra], "").check(403);
    }
    upstream.check_requests(&[]);

    let response = request(
        &server,
        "GET",
        CHECK,
        &[
            cookie,
            ACTION,
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
            ("Sec-Fetch-Mode", "cors"),
            ("Sec-Fetch-Dest", "empty"),
        ],
        "",
    );
    assert_eq!(response.header("Cache-Control"), "no-store");
    let mut result = response.json(200);
    assert!(
        result
            .as_object_mut()
            .unwrap()
            .remove("install_hint")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("No prebuilt openbeans binary")
    );
    assert_eq!(
        result,
        json!({
            "current_version": health["version"],
            "latest_version": version,
            "update_available": true,
            "release_url": format!("https://github.com/{REPO}/releases/tag/v{version}"),
            "published_at": published_at,
            "notes_summary": notes,
            "update_command": "openbeans update",
        }),
    );
    upstream.check_requests(&[RELEASE_PATH]);
}

#[test]
fn update_check_returns_clean_errors_and_allows_retry_with_bearer_only() {
    let version = env!("CARGO_PKG_VERSION");
    let upstream = Upstream::new([
        (503, json!({"message": "mock upstream diagnostic"})),
        (200, json!({"unexpected": "invalid release"})),
        (200, release(version, None, "")),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let server = upstream.server(&dir);

    for _ in 0..2 {
        let response = request(&server, "GET", CHECK, &[BEARER], "");
        assert_eq!(
            response.json(502),
            json!({"error": "Could not check for updates. Check the server's internet connection and try again."}),
        );
    }
    let current = request(&server, "GET", CHECK, &[BEARER], "").json(200);
    assert_eq!(current["current_version"], version);
    assert_eq!(current["latest_version"], version);
    assert_eq!(current["update_available"], false);
    assert!(current["published_at"].is_null());
    upstream.check_requests(&[RELEASE_PATH, RELEASE_PATH, RELEASE_PATH]);
}

#[test]
fn overlapping_update_checks_leave_other_workers_available() {
    let (started, first_request) = mpsc::sync_channel(1);
    let (finish, resume) = mpsc::sync_channel(1);
    let mut first = true;
    let upstream = Upstream::new(std::iter::from_fn(move || {
        if !std::mem::take(&mut first) {
            return None;
        }
        started.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(3)).unwrap();
        Some((200, release("999.1.2", None, "")))
    }));
    let dir = tempfile::tempdir().unwrap();
    let server = upstream.server_for(&dir, Binary::Desktop);
    thread::scope(|scope| {
        let checking = scope.spawn(|| request(&server, "GET", CHECK, &[BEARER], ""));
        first_request.recv_timeout(Duration::from_secs(3)).unwrap();
        let busy = request(&server, "GET", CHECK, &[BEARER], "").json(409);
        request(&server, "GET", "/books/api/health", &[BEARER], "").check(200);
        finish.send(()).unwrap();
        assert!(
            busy["error"]
                .as_str()
                .unwrap()
                .contains("already in progress")
        );
        let release = checking.join().unwrap().json(200);
        assert_eq!(release["update_command"], "openbeans-desktop update");
        assert!(
            release["install_hint"]
                .as_str()
                .unwrap()
                .contains("openbeans-desktop")
        );
    });
    upstream.check_requests(&[RELEASE_PATH]);
}
