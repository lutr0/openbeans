#[cfg(test)]
mod update_tests;

use std::{
    borrow::Cow,
    fs::File,
    io::{self, Cursor, Read, Write},
    sync::Mutex,
};

use openbeans_update::Binary;
use serde::Serialize;
use tiny_http::{Header, Method, Request, Response, StatusCode};

use crate::{
    api,
    auth::{self, Auth, Authentication},
    mutations,
    privacy::scrub,
    state::LedgerState,
};

pub(crate) type ApiResult<T> = Result<T, ApiError>;

const NORMAL_BODY: usize = 256 * 1024;
const IMPORT_BODY: usize = 16 * 1024 * 1024;
const JSON_REPLY: usize = 16 * 1024 * 1024;
const JSON: &str = "application/json; charset=utf-8";
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data: blob:; connect-src 'self'; frame-src blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'; require-trusted-types-for 'script'";

pub(crate) struct ApiError {
    status: u16,
    message: Cow<'static, str>,
}

impl ApiError {
    pub fn bad(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(400, message)
    }
    pub fn unauthorized() -> Self {
        Self::new(401, "Authentication required")
    }
    pub fn forbidden(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(403, message)
    }
    pub fn missing(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(404, message)
    }
    pub fn conflict(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(409, message)
    }
    pub fn too_large(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(413, message)
    }
    pub fn internal() -> Self {
        Self::new(500, "Could not complete the request")
    }
    pub fn bad_gateway(message: &'static str) -> Self {
        Self::new(502, message)
    }

    fn new(status: u16, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn reply(self) -> Reply {
        let mut reply = Reply::bytes(
            JSON,
            serde_json::json!({"error": scrub(&self.message)})
                .to_string()
                .into_bytes(),
        );
        reply.status = self.status;
        if self.status == 401 {
            reply = reply.with_header("WWW-Authenticate", "Bearer realm=\"OpenBeans\"");
        }
        reply
    }
}

pub(crate) struct Params<'a>(Vec<(Cow<'a, str>, Cow<'a, str>)>);

impl<'a> Params<'a> {
    fn read(query: &'a str) -> Self {
        Self(url::form_urlencoded::parse(query.as_bytes()).collect())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, value)| value.as_ref())
    }

    pub fn page(&self, default: usize, cap: usize) -> ApiResult<(usize, usize)> {
        let number = |key, default| {
            self.get(key).map_or(Ok(default), |value| {
                value
                    .parse::<usize>()
                    .map_err(|_| ApiError::bad(format!("Invalid {key}")))
            })
        };
        let limit = number("limit", default)?;
        let offset = number("offset", 0)?;
        if limit == 0 || offset > i64::MAX as usize {
            return Err(ApiError::bad(
                "Limit must be positive and offset must fit in a signed 64-bit integer",
            ));
        }
        Ok((limit.min(cap), offset))
    }
}

// A cap on serialized bytes in addition to the limits on rows and request size.
#[derive(Default)]
struct JsonBuffer(Vec<u8>);

impl Write for JsonBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > JSON_REPLY - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "response exceeds limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum Body {
    Static(&'static str),
    Bytes(Vec<u8>),
    File(File, usize),
}

pub(crate) struct Reply {
    body: Body,
    status: u16,
    content_type: &'static str,
    headers: Vec<Header>,
}

impl Reply {
    fn new(content_type: &'static str, body: Body) -> Self {
        Self {
            body,
            status: 200,
            content_type,
            headers: Vec::new(),
        }
    }

    pub fn json(data: impl Serialize) -> ApiResult<Self> {
        let mut buffer = JsonBuffer::default();
        serde_json::to_writer(&mut buffer, &data).map_err(|error| {
            if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
                ApiError::too_large("Response exceeds 16 MiB; select a smaller range or page")
            } else {
                ApiError::internal()
            }
        })?;
        Ok(Self::bytes(JSON, buffer.0))
    }

    pub fn bytes(content_type: &'static str, mut bytes: Vec<u8>) -> Self {
        if (content_type == JSON || content_type.starts_with("text/csv"))
            && let Ok(text) = std::str::from_utf8(&bytes)
            && let Cow::Owned(redacted) = scrub(text)
        {
            bytes = redacted.into_bytes();
        }
        Self::new(content_type, Body::Bytes(bytes))
    }

    pub fn file(content_type: &'static str, file: File, len: usize) -> Self {
        Self::new(content_type, Body::File(file, len))
    }

    pub fn with_header(mut self, name: &'static str, value: impl AsRef<str>) -> Self {
        self.headers.push(make_header(name, value.as_ref()));
        self
    }

    fn send(self, request: Request) -> io::Result<()> {
        let headers = [
            ("Content-Type", self.content_type),
            ("X-Content-Type-Options", "nosniff"),
            ("X-Frame-Options", "DENY"),
            ("Referrer-Policy", "no-referrer"),
            ("Content-Security-Policy", POLICY),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            ("Cache-Control", "no-store"),
        ];
        let headers = self
            .headers
            .into_iter()
            .chain(headers.map(|(name, value)| make_header(name, value)))
            .collect();
        let (reader, len): (Box<dyn Read>, usize) = match self.body {
            Body::Static(text) => (Box::new(Cursor::new(text.as_bytes())), text.len()),
            Body::Bytes(bytes) => {
                let len = bytes.len();
                (Box::new(Cursor::new(bytes)), len)
            }
            Body::File(file, len) => (Box::new(file.take(len as u64)), len),
        };
        request.respond(Response::new(
            StatusCode(self.status),
            headers,
            reader,
            Some(len),
            None,
        ))
    }
}

fn make_header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid HTTP response header")
}

pub(crate) fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

pub(crate) struct Router {
    pub ledger: LedgerState,
    pub auth: Auth,
    pub base_path: String,
    pub local_only: bool,
    pub update_binary: Binary,
    pub update_check: Mutex<()>,
    #[cfg(test)]
    pub update_source: Option<(&'static str, String)>,
}

impl Router {
    pub fn respond(&self, mut request: Request) {
        let reply = self.route(&mut request).unwrap_or_else(ApiError::reply);
        let _ = reply.send(request);
    }

    fn route(&self, request: &mut Request) -> ApiResult<Reply> {
        if self.local_only && !auth::loopback_host(request) {
            return Err(ApiError::forbidden(
                "Use localhost to reach this unauthenticated server",
            ));
        }
        // Reject ambiguous authorities before verifying browser origins.
        for name in ["Host", "Origin"] {
            if request
                .headers()
                .iter()
                .filter(|h| h.field.equiv(name))
                .take(2)
                .count()
                > 1
            {
                return Err(ApiError::bad("Duplicate request authority"));
            }
        }
        if request.url().len() > 8192 {
            return Err(ApiError::new(414, "Request URL is too long"));
        }
        let (path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
        let path = path
            .strip_prefix(&self.base_path)
            .filter(|path| path.is_empty() || path.starts_with('/'))
            .ok_or_else(not_found)?;
        let get = matches!(request.method(), Method::Get | Method::Head);
        if path.is_empty() && !self.base_path.is_empty() && get {
            let mut reply = Reply::bytes("text/plain; charset=utf-8", Vec::new())
                .with_header("Location", format!("{}/", self.base_path));
            reply.status = 308;
            return Ok(reply);
        }
        if !path.starts_with("/api/") {
            return if get {
                assets(path).ok_or_else(not_found)
            } else {
                Err(not_found())
            };
        }
        if header(request, "Sec-Fetch-Site") == Some("cross-site") {
            return Err(ApiError::forbidden(
                "Cross-site API requests are not allowed",
            ));
        }
        let post = request.method() == &Method::Post;
        if get && path == "/api/auth/status" {
            return self.auth.status(request, self.ledger.read_only);
        }
        let login = post && path == "/api/auth/login";
        let authentication = if login {
            Authentication::Anonymous
        } else {
            self.auth
                .authenticate(request)
                .ok_or_else(ApiError::unauthorized)?
        };
        if path == "/api/update/check" {
            return self.check_update(request, authentication);
        }
        let params = get.then(|| Params::read(query));
        if let Some(params) = params {
            return match path {
                "/api/triage" | "/api/quick-add/meta" => {
                    mutations::get(path, &params, &self.ledger)
                }
                _ => api::get(path, &params, &self.ledger),
            };
        }
        if !post {
            return Ok(method_not_allowed(
                "GET, HEAD, POST",
                "Only GET, HEAD and POST are supported",
            ));
        }
        auth::verify_origin(request)?;
        let workflow = matches!(
            path,
            "/api/quick-add/preview"
                | "/api/quick-add/commit"
                | "/api/triage/preview"
                | "/api/triage/commit"
                | "/api/import/sample"
                | "/api/import/parse"
                | "/api/import/preview"
                | "/api/import/commit"
                | "/api/cache/rebuild"
        );
        if workflow && self.ledger.read_only {
            return Err(ApiError::forbidden("Server is read-only"));
        }
        if !(workflow
            || matches!(
                path,
                "/api/auth/login" | "/api/auth/logout" | "/api/queries/run"
            ))
        {
            return Err(not_found());
        }
        // Copy only on POST: reading the body subsequently takes a mutable request.
        let path = path.to_owned();
        let query = query.to_owned();
        let cap = if path == "/api/import/parse" {
            IMPORT_BODY
        } else {
            NORMAL_BODY
        };
        let body = read_body(request, cap)?;
        match path.as_str() {
            "/api/auth/login" => self.auth.login(request, &body),
            "/api/auth/logout" => self.auth.logout(request),
            "/api/queries/run" => api::run_query(&body, &Params::read(&query), &self.ledger),
            _ => mutations::post(&path, &body, &self.ledger),
        }
    }

    fn check_update(&self, request: &Request, authentication: Authentication) -> ApiResult<Reply> {
        if request.method() != &Method::Get {
            return Ok(method_not_allowed("GET", "Only GET is supported"));
        }
        auth::verify_origin(request)?;
        if header(request, "Sec-Fetch-Site").is_some_and(|site| site != "same-origin")
            || header(request, "Sec-Fetch-Mode")
                .is_some_and(|mode| !matches!(mode, "cors" | "same-origin"))
            || header(request, "Sec-Fetch-Dest").is_some_and(|dest| dest != "empty")
            || header(request, "Sec-Purpose").is_some()
            || header(request, "Purpose").is_some()
        {
            return Err(ApiError::forbidden(
                "Updates can only be checked by an explicit same-origin API request",
            ));
        }
        // Browser navigation and prefetch cannot set the action header. A valid
        // bearer token already indicates an explicit API request from a terminal.
        if !matches!(authentication, Authentication::Bearer)
            && header(request, "X-OpenBeans-Action") != Some("check-update")
        {
            return Err(ApiError::forbidden("Send X-OpenBeans-Action: check-update"));
        }
        let _in_progress = self.update_check.try_lock().map_err(|_| {
            ApiError::conflict("An update check is already in progress. Try again shortly.")
        })?;

        #[cfg(not(test))]
        let (repo, api_base) = (None, None);
        #[cfg(test)]
        let (repo, api_base) = self
            .update_source
            .as_ref()
            .map_or((None, None), |(repo, base)| {
                (Some(*repo), Some(base.as_str()))
            });
        api::check_update(repo, api_base, self.update_binary)
    }
}

fn method_not_allowed(allow: &'static str, message: &'static str) -> Reply {
    ApiError::new(405, message)
        .reply()
        .with_header("Allow", allow)
}

fn read_body(request: &mut Request, cap: usize) -> ApiResult<Vec<u8>> {
    if request.body_length().is_some_and(|len| len > cap) {
        return Err(body_too_large(cap));
    }
    let json = header(request, "Content-Type").is_some_and(|kind| {
        kind.split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
    });
    if !json
        && (request.body_length().is_some_and(|len| len != 0)
            || header(request, "Transfer-Encoding").is_some())
    {
        return Err(ApiError::new(415, "Use Content-Type: application/json"));
    }
    let mut body = Vec::new();
    request
        .as_reader()
        .take(cap as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|_| ApiError::bad("Could not read request body"))?;
    if body.len() > cap {
        return Err(body_too_large(cap));
    }
    Ok(body)
}

fn body_too_large(cap: usize) -> ApiError {
    ApiError::too_large(format!("Request body exceeds {cap} bytes"))
}

fn not_found() -> ApiError {
    ApiError::missing("No such endpoint")
}

fn assets(path: &str) -> Option<Reply> {
    let (kind, text) = match path {
        "/" | "/index.html" => (
            "text/html; charset=utf-8",
            include_str!("../web/index.html"),
        ),
        "/styles.css" => ("text/css; charset=utf-8", include_str!("../web/styles.css")),
        "/app.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/app.js"),
        ),
        "/theme.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/theme.js"),
        ),
        "/dom.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/dom.js"),
        ),
        "/charts.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/charts.js"),
        ),
        "/views.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/views.js"),
        ),
        _ => return None,
    };
    Some(Reply::new(kind, Body::Static(text)))
}
