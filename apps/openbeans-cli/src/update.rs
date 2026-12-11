use anyhow::{Context, Result};
use clap::Args;
use openbeans_update::{Binary, InstallMode, InstallOutcome, ReleaseClient};

#[derive(Args)]
pub struct UpdateArgs {
    /// Report release availability without downloading an archive.
    #[arg(long, conflicts_with_all = ["yes", "dry_run"])]
    check: bool,
    /// Apply the verified update without prompting (the default).
    #[arg(long, conflicts_with = "dry_run")]
    yes: bool,
    /// Select an exact release tag, including an older version or prerelease.
    #[arg(long, value_name = "TAG")]
    version: Option<String>,
    /// Download and verify the release without replacing the executable.
    #[arg(long)]
    dry_run: bool,
}

impl UpdateArgs {
    pub fn run(self, binary: Binary) -> Result<()> {
        let client = ReleaseClient::new(None, env!("CARGO_PKG_VERSION"), None, binary)?;
        let release = client.check(self.version.as_deref())?;
        if self.check || !release.update_available && self.version.is_none() {
            if self.version.is_some() {
                println!(
                    "Release {} (installed: v{})",
                    release.latest_tag, release.current_version
                );
            } else {
                println!("{}", release.status());
            }
            if (release.update_available || self.version.is_some()) && !release.can_install() {
                println!("{}", release.install_hint());
            }
            return Ok(());
        }

        let mode = if self.dry_run {
            InstallMode::VerifyOnly
        } else {
            InstallMode::Replace
        };
        let executable =
            std::env::current_exe().context("Could not locate the running executable")?;
        match client.install_update(&release, &executable, mode)? {
            InstallOutcome::Verified => println!(
                "Verified {} {}. Dry run; no files replaced.",
                binary.name(),
                release.latest_tag
            ),
            InstallOutcome::Replaced => {
                println!("Updated {} to {}", binary.name(), release.latest_tag)
            }
            #[cfg(windows)]
            InstallOutcome::Scheduled => println!(
                "Verified {} {}. Waiting for this process to exit before replacing it.",
                binary.name(),
                release.latest_tag
            ),
        }
        Ok(())
    }
}
