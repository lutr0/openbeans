use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tiny_http::Request;
use url::{Host, Url};

use crate::{
    generate_token,
    http::{ApiError, ApiResult, Reply, header},
};

const COOKIE: &str = "openbeans_session";
const SESSION_SECONDS: u64 = 12 * 60 * 60;
const SESSION_LIMIT: usize = 256;
type Hash = [u8; 32];

struct Session {
    digest: Hash,
    expires: Instant,
}

pub(crate) enum Authentication {
    Anonymous,
    Bearer,
    Session,
}

pub(crate) struct Auth {
    token: Option<Hash>,
    sessions: Mutex<VecDeque<Session>>,
}

impl Auth {
    pub fn new(token: Option<&str>) -> Self {
        Self {
            token: token.map(digest),
            sessions: Mutex::new(VecDeque::new()),
        }
    }

    pub fn required(&self) -> bool {
        self.token.is_some()
    }

    pub fn authenticate(&self, request: &Request) -> Option<Authentication> {
        let Some(expected) = &self.token else {
            return Some(Authentication::Anonymous);
        };
        if header(request, "Authorization")
            .and_then(|value| value.split_once(' '))
            .is_some_and(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("bearer") && matches(expected, token)
            })
        {
            return Some(Authentication::Bearer);
        }
        let cookie = session_cookie(request)?;
        let now = Instant::now();
        self.sessions
            .lock()
            .is_ok_and(|sessions| {
                let supplied = digest(cookie);
                sessions
                    .iter()
                    .any(|session| session.expires > now && equal(&session.digest, &supplied))
            })
            .then_some(Authentication::Session)
    }

    pub fn status(&self, request: &Request, read_only: bool) -> ApiResult<Reply> {
        #[derive(serde::Serialize)]
        struct Status {
            auth_required: bool,
            authenticated: bool,
            read_only: bool,
        }
        Reply::json(Status {
            auth_required: self.required(),
            authenticated: self.authenticate(request).is_some(),
            read_only,
        })
    }

    pub fn login(&self, request: &Request, body: &[u8]) -> ApiResult<Reply> {
        #[derive(Deserialize)]
        struct Login {
            token: String,
        }
        let Some(expected) = &self.token else {
            return Reply::json(serde_json::json!({"ok": true}));
        };
        let input = serde_json::from_slice::<Login>(body)
            .map_err(|_| ApiError::bad("Expected a JSON token"))?;
        if !matches(expected, &input.token) {
            return Err(ApiError::unauthorized());
        }
        let secret = generate_token().map_err(|_| ApiError::internal())?;
        let now = Instant::now();
        let mut sessions = self.sessions.lock().map_err(|_| ApiError::internal())?;
        let previous = session_cookie(request).map(digest);
        sessions.retain(|session| {
            session.expires > now && !previous.is_some_and(|hash| equal(&session.digest, &hash))
        });
        if sessions.len() == SESSION_LIMIT {
            sessions.pop_front();
        }
        sessions.push_back(Session {
            digest: digest(&secret),
            expires: now + Duration::from_secs(SESSION_SECONDS),
        });
        cookie_reply(request, &secret, SESSION_SECONDS)
    }

    pub fn logout(&self, request: &Request) -> ApiResult<Reply> {
        if let Some(cookie) = session_cookie(request) {
            let supplied = digest(cookie);
            self.sessions
                .lock()
                .map_err(|_| ApiError::internal())?
                .retain(|session| !equal(&session.digest, &supplied));
        }
        cookie_reply(request, "", 0)
    }
}

fn digest(value: &str) -> Hash {
    Sha256::digest(value.as_bytes()).into()
}

fn matches(expected: &Hash, supplied: &str) -> bool {
    equal(expected, &digest(supplied))
}

fn equal(left: &Hash, right: &Hash) -> bool {
    left.iter()
        .zip(right)
        .fold(0u8, |diff, (&a, &b)| diff | (a ^ b))
        == 0
}

fn session_cookie(request: &Request) -> Option<&str> {
    header(request, "Cookie")?.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == COOKIE && value.len() == 64).then_some(value)
    })
}

fn cookie_reply(request: &Request, secret: &str, age: u64) -> ApiResult<Reply> {
    let secure = if is_https(request) { "; Secure" } else { "" };
    Ok(Reply::json(serde_json::json!({"ok": true}))?.with_header(
        "Set-Cookie",
        format!("{COOKIE}={secret}; HttpOnly; SameSite=Strict; Path=/; Max-Age={age}{secure}"),
    ))
}

fn is_https(request: &Request) -> bool {
    request.secure()
        || (request
            .remote_addr()
            .is_some_and(|addr| addr.ip().is_loopback())
            && header(request, "X-Forwarded-Proto") == Some("https"))
}

fn authority_url(scheme: &str, authority: &str) -> Option<Url> {
    if !matches!(scheme, "http" | "https")
        || authority.is_empty()
        || authority
            .bytes()
            .any(|b| !b.is_ascii_graphic() || b"/?#@\\%".contains(&b))
    {
        return None;
    }
    Url::parse(&format!("{scheme}://{authority}"))
        .ok()
        .filter(|url| url.host().is_some())
}

fn request_origin(request: &Request) -> Option<Url> {
    let scheme = if is_https(request) { "https" } else { "http" };
    authority_url(scheme, header(request, "Host")?)
}

pub(crate) fn loopback_host(request: &Request) -> bool {
    request_origin(request).is_some_and(|origin| match origin.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    })
}

pub(crate) fn verify_origin(request: &Request) -> ApiResult<()> {
    if let Some(origin) = header(request, "Origin") {
        let actual = origin
            .split_once("://")
            .and_then(|(s, h)| authority_url(s, h));
        let expected = request_origin(request);
        if !matches!((actual, expected), (Some(a), Some(b)) if a.origin() == b.origin()) {
            return Err(ApiError::forbidden("Origin does not match this server"));
        }
    }
    Ok(())
}
