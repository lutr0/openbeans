#![forbid(unsafe_code)]

mod api;
mod auth;
mod config;
mod http;
mod mutations;
mod privacy;
mod state;

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, anyhow};
use auth::Auth;
use http::Router;
use openbeans_update::Binary;
use state::LedgerState;

pub use config::{ServeConfig, demo_path, generate_token};

/// A running headless server. Dropping the handle stops its background workers.
#[must_use]
pub struct Server {
    addr: SocketAddr,
    stopped: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl Server {
    /// Validate the network policy, load the ledger, and start accepting requests.
    pub fn start(config: ServeConfig) -> Result<Self> {
        Self::start_with_binary(config, Binary::Cli)
    }

    /// Start serving a ledger with update advice for the given executable.
    pub fn start_with_binary(config: ServeConfig, binary: Binary) -> Result<Self> {
        Self::start_with_router(config, binary, |_| {})
    }

    fn start_with_router(
        mut config: ServeConfig,
        update_binary: Binary,
        configure: impl FnOnce(&mut Router),
    ) -> Result<Self> {
        let listener = config.prepare()?;
        let addr = listener.local_addr()?;
        let root = config::resolve_ledger(&config.ledger)?;
        let mut router = Router {
            ledger: LedgerState::open(root, config.read_only)?,
            auth: Auth::new(config.token.as_deref()),
            base_path: config.base_path,
            local_only: addr.ip().is_loopback()
                && !config.allow_unauthenticated
                && config.token.is_none(),
            update_binary,
            update_check: std::sync::Mutex::new(()),
            #[cfg(test)]
            update_source: None,
        };
        configure(&mut router);
        let router = Arc::new(router);
        let http = Arc::new(
            tiny_http::Server::from_listener(listener, None).map_err(|error| anyhow!(error))?,
        );
        let mut server = Self {
            addr,
            stopped: Arc::new(AtomicBool::new(false)),
            workers: Vec::new(),
        };
        for worker in 0..4 {
            let (http, router, stopped) = (http.clone(), router.clone(), server.stopped.clone());
            server.workers.push(
                thread::Builder::new()
                    .name(format!("openbeans-http-{worker}"))
                    .spawn(move || {
                        const IDLE: Duration = Duration::from_millis(200);
                        while !stopped.load(Ordering::Relaxed) {
                            match http.recv_timeout(IDLE) {
                                Ok(Some(request)) => router.respond(request),
                                Ok(None) => (),
                                Err(_) => thread::park_timeout(IDLE),
                            }
                        }
                    })?,
            );
        }
        if config.watch {
            let stopped = server.stopped.clone();
            server.workers.push(
                thread::Builder::new()
                    .name("openbeans-watch".to_owned())
                    .spawn(move || {
                        loop {
                            thread::park_timeout(Duration::from_millis(1200));
                            if stopped.load(Ordering::Relaxed) {
                                break;
                            }
                            router.ledger.watch_once();
                        }
                    })?,
            );
        }
        Ok(server)
    }

    /// Bound address, including the assigned port when started with port zero.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Block until an interrupt or termination signal stops the server.
    pub fn wait(mut self) -> Result<()> {
        let stopped = self.stopped.clone();
        let waiting = thread::current();
        ctrlc::set_handler(move || {
            stopped.store(true, Ordering::Relaxed);
            waiting.unpark();
        })
        .context("Install shutdown signal handler")?;
        while !self.stopped.load(Ordering::Relaxed) {
            thread::park();
        }
        self.join_workers()
    }

    /// Stop accepting requests and wait for workers to release the ledger.
    pub fn shutdown(mut self) -> Result<()> {
        self.join_workers()
    }

    fn join_workers(&mut self) -> Result<()> {
        self.stopped.store(true, Ordering::Relaxed);
        for worker in &self.workers {
            worker.thread().unpark();
        }
        let mut failed = false;
        for worker in self.workers.drain(..) {
            failed |= worker.join().is_err();
        }
        if failed {
            Err(anyhow!("An OpenBeans server worker stopped unexpectedly"))
        } else {
            Ok(())
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.join_workers();
    }
}
