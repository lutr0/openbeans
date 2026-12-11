use std::{
    env,
    net::{SocketAddr, TcpListener, ToSocketAddrs},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use openbeans_store::IndexCache;

/// Settings for the headless HTTP server.
#[derive(Clone)]
pub struct ServeConfig {
    /// Use the fictional demo ledger when empty.
    pub ledger: PathBuf,
    pub bind: String,
    pub token: Option<String>,
    pub allow_unauthenticated: bool,
    pub read_only: bool,
    pub watch: bool,
    pub base_path: String,
}

impl Default for ServeConfig {
    fn default() -> Self {
        Self {
            ledger: PathBuf::new(),
            bind: "127.0.0.1:8787".to_owned(),
            token: None,
            allow_unauthenticated: false,
            read_only: false,
            watch: true,
            base_path: String::new(),
        }
    }
}

impl ServeConfig {
    pub(crate) fn prepare(&mut self) -> Result<TcpListener> {
        if self.token.is_none() {
            self.token = match env::var("OPENBEANS_TOKEN") {
                Ok(token) => Some(token),
                Err(env::VarError::NotPresent) => None,
                Err(_) => bail!("OPENBEANS_TOKEN must be valid text"),
            };
        }
        if let Some(token) = &self.token {
            ensure!(
                !token.is_empty()
                    && token.len() <= 4096
                    && token.bytes().all(|b| b.is_ascii_graphic()),
                "A token must contain 1 to 4096 printable ASCII characters with no spaces"
            );
        }
        self.base_path
            .truncate(self.base_path.trim_end_matches('/').len());
        ensure!(
            self.base_path.is_empty()
                || self.base_path.strip_prefix('/').is_some_and(|path| {
                    path.split('/').all(|part| {
                        !matches!(part, "" | "." | "..")
                            && part
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c))
                    })
                }),
            "--base-path must be a URL path such as /books"
        );
        let addresses: Vec<SocketAddr> = self
            .bind
            .to_socket_addrs()
            .with_context(|| format!("Resolve bind address {}", self.bind))?
            .collect();
        ensure!(
            !addresses.is_empty(),
            "Bind address resolved to no addresses"
        );
        if self.token.is_none()
            && !self.allow_unauthenticated
            && addresses.iter().any(|a| !a.ip().is_loopback())
        {
            bail!(
                "Refusing to bind non-loopback address without authentication. Pass --token <secret>, --generate-token, or --allow-unauthenticated."
            );
        }
        TcpListener::bind(addresses.as_slice()).with_context(|| format!("Bind {}", self.bind))
    }
}

/// Generate a token with 256 bits of operating-system randomness.
pub fn generate_token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Operating-system randomness unavailable"))?;
    Ok(hex::encode(bytes))
}

/// Open or atomically install the bundled US demo in the local cache.
pub fn demo_path() -> Result<PathBuf> {
    let root = IndexCache::default_dir().with_file_name("openbeans-demo");
    let destination = root.join("us-v1");
    let main = destination.join("main.beancount");
    if !main.is_file() {
        std::fs::create_dir_all(&root)?;
        let staging = tempfile::Builder::new().prefix(".demo-").tempdir_in(root)?;
        openbeans_core::generate_demo(staging.path())?;
        match std::fs::rename(staging.path(), destination) {
            Ok(()) => (),
            Err(_) if main.is_file() => (),
            Err(err) => return Err(err).context("Install demo ledger"),
        }
    }
    Ok(main)
}

pub(crate) fn resolve_ledger(ledger: &Path) -> Result<PathBuf> {
    if ledger.as_os_str().is_empty() {
        return demo_path();
    }
    let root = ledger.canonicalize().context("Resolve ledger file")?;
    ensure!(root.is_file(), "The ledger must be a regular file");
    Ok(root)
}
