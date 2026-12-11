#![forbid(unsafe_code)]

mod benchmark;
mod update;

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use openbeans_serve::{ServeConfig, Server, generate_token};
use openbeans_update::Binary;

pub use benchmark::bench;
pub use update::UpdateArgs;

#[derive(Args)]
pub struct LedgerArgs {
    /// A main .beancount or .bean file; includes are loaded automatically.
    #[arg(value_name = "LEDGER", conflicts_with_all = ["file", "demo"])]
    ledger: Option<PathBuf>,
    /// Open a specific ledger instead of the demo.
    #[arg(long, value_name = "LEDGER", conflicts_with = "demo")]
    file: Option<PathBuf>,
    /// Open the bundled fictional US household ledger (default).
    #[arg(long)]
    demo: bool,
}

impl LedgerArgs {
    pub fn path(&self) -> Option<&Path> {
        self.file.as_deref().or(self.ledger.as_deref())
    }
}

#[derive(Args)]
pub struct ServeArgs {
    #[command(flatten)]
    ledger: LedgerArgs,
    /// Local address and port to listen on.
    #[arg(long, value_name = "ADDRESS", default_value = "127.0.0.1:8787")]
    bind: String,
    /// Authenticate with this token instead of --token-file, --generate-token, or OPENBEANS_TOKEN.
    #[arg(long, value_name = "SECRET")]
    token: Option<String>,
    /// Read a token from a text file instead of generating one or using OPENBEANS_TOKEN.
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,
    /// Generate a random token and print it once after startup.
    #[arg(long)]
    generate_token: bool,
    /// Permit a non-loopback bind without a token.
    #[arg(long)]
    allow_unauthenticated: bool,
    /// Disable API operations that modify the ledger or rebuild its index.
    #[arg(long)]
    read_only: bool,
    /// Do not watch ledger files for external changes.
    #[arg(long)]
    no_watch: bool,
    /// Serve under a URL prefix, e.g. /books behind a reverse proxy.
    #[arg(long, value_name = "PREFIX", default_value = "")]
    base_path: String,
}

impl ServeArgs {
    pub fn run(self, binary: Binary) -> Result<()> {
        let (token, generated) = credentials(self.token, self.token_file, self.generate_token)?;
        let server = Server::start_with_binary(
            ServeConfig {
                ledger: self.ledger.file.or(self.ledger.ledger).unwrap_or_default(),
                bind: self.bind,
                token,
                allow_unauthenticated: self.allow_unauthenticated,
                read_only: self.read_only,
                watch: !self.no_watch,
                base_path: self.base_path.clone(),
            },
            binary,
        )?;
        {
            let mut stdout = io::stdout().lock();
            writeln!(
                stdout,
                "OpenBeans listening at http://{}{}/",
                server.addr(),
                self.base_path.trim_end_matches('/')
            )?;
            if let Some(token) = generated {
                writeln!(stdout, "OpenBeans token: {token}")?;
            }
            stdout.flush()?;
        }
        server.wait()
    }
}

fn credentials(
    token: Option<String>,
    token_file: Option<PathBuf>,
    generate: bool,
) -> Result<(Option<String>, Option<String>)> {
    if let Some(token) = token {
        ensure!(!token.trim().is_empty(), "--token must not be empty");
        return Ok((Some(token), None));
    }
    if let Some(path) = token_file {
        let mut token = fs::read_to_string(path).context("Could not read --token-file")?;
        token.truncate(token.trim_end_matches(['\r', '\n']).len());
        ensure!(!token.trim().is_empty(), "--token-file must not be empty");
        return Ok((Some(token), None));
    }
    if generate {
        let token = generate_token()?;
        return Ok((Some(token.clone()), Some(token)));
    }
    // Server::start handles OPENBEANS_TOKEN when no CLI credential is selected.
    Ok((None, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_credentials_override_lower_priority_sources() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("token.txt");
        assert_eq!(
            credentials(Some("explicit".into()), Some(path.clone()), true)?,
            (Some("explicit".into()), None)
        );
        assert!(credentials(None, Some(path.clone()), true).is_err());
        fs::write(&path, "file-token\r\n")?;
        assert_eq!(
            credentials(None, Some(path.clone()), true)?,
            (Some("file-token".into()), None)
        );
        fs::write(&path, "\r\n")?;
        assert!(credentials(None, Some(path), true).is_err());
        assert!(credentials(Some(" ".into()), None, true).is_err());
        Ok(())
    }

    #[test]
    fn only_generated_credentials_are_printable() -> Result<()> {
        assert_eq!(credentials(None, None, false)?, (None, None));
        let (token, generated) = credentials(None, None, true)?;
        let generated = generated.unwrap();
        assert_eq!(token.as_deref(), Some(generated.as_str()));
        assert_eq!(generated.len(), 64);
        assert!(generated.bytes().all(|byte| byte.is_ascii_hexdigit()));
        Ok(())
    }
}
