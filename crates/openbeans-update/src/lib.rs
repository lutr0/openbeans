#![forbid(unsafe_code)]

mod install;

use std::{env, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::Deserialize;
use ureq::{Agent, Body, http::Response};
use url::Url;

pub use install::{InstallMode, InstallOutcome};

const DEFAULT_REPO: &str = "lutr0/openbeans";
const GITHUB_API: &str = "https://api.github.com/";
const CHECKSUMS_NAME: &str = "SHA256SUMS.txt";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Binary {
    Cli,
    Desktop,
}

impl Binary {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Cli => "openbeans",
            Self::Desktop => "openbeans-desktop",
        }
    }

    pub const fn update_command(self) -> &'static str {
        match self {
            Self::Cli => "openbeans update",
            Self::Desktop => "openbeans-desktop update",
        }
    }

    const fn package(self) -> &'static str {
        match self {
            Self::Cli => "openbeans-cli",
            Self::Desktop => "openbeans-desktop",
        }
    }
}

pub const fn current_target() -> Option<&'static str> {
    if cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) {
        Some("x86_64-unknown-linux-gnu")
    } else if cfg!(all(
        target_os = "linux",
        target_arch = "aarch64",
        target_env = "gnu"
    )) {
        Some("aarch64-unknown-linux-gnu")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(
        target_os = "windows",
        target_arch = "x86_64",
        target_env = "msvc"
    )) {
        Some("x86_64-pc-windows-msvc")
    } else {
        None
    }
}

fn version(input: &str) -> Result<Version> {
    Version::parse(input.strip_prefix('v').unwrap_or(input))
        .with_context(|| format!("Invalid semantic version: {input:?}"))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (version(current), version(latest)) {
        (Ok(current), Ok(latest)) => latest.cmp_precedence(&current).is_gt(),
        _ => false,
    }
}

#[derive(Debug)]
pub struct UpdateCheck {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub update_available: bool,
    pub release_url: String,
    pub published_at: Option<String>,
    pub notes_summary: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub checksums_url: Option<String>,
    binary: Binary,
    target: Option<&'static str>,
}

impl UpdateCheck {
    pub fn status(&self) -> String {
        if self.update_available {
            format!("Update available: v{}", self.latest_version)
        } else {
            format!("Up to date (v{})", self.current_version)
        }
    }

    pub fn can_install(&self) -> bool {
        self.asset_url.is_some() && self.checksums_url.is_some()
    }

    pub fn install_hint(&self) -> String {
        let reason = if self.asset_url.is_none() {
            format!(
                "No prebuilt {} binary for {} in {}.",
                self.binary.name(),
                self.target.unwrap_or("this platform"),
                self.latest_tag
            )
        } else {
            format!(
                "{} has no {CHECKSUMS_NAME}; refusing to install.",
                self.latest_tag
            )
        };
        format!(
            "{reason} In a source checkout, run `git pull && cargo build --release -p {}`.",
            self.binary.package()
        )
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    published_at: Option<String>,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

pub struct ReleaseClient {
    agent: Agent,
    api: Url,
    repo: String,
    current: Version,
    binary: Binary,
    target: Option<&'static str>,
    mock_http: bool,
}

impl ReleaseClient {
    pub fn new(
        repo: Option<&str>,
        current_version: &str,
        api_base_override: Option<&str>,
        binary: Binary,
    ) -> Result<Self> {
        let repo = repo.map_or_else(
            || env::var("OPENBEANS_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_owned()),
            str::to_owned,
        );
        let valid_part = |part: &str| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
        };
        ensure!(
            repo.split_once('/')
                .is_some_and(|(owner, name)| valid_part(owner) && valid_part(name)),
            "Release repository must be in owner/repo form"
        );
        let current = version(current_version)?;
        let api = Url::parse(api_base_override.unwrap_or(GITHUB_API))
            .context("Invalid release API URL")?;
        let mock_http = api_base_override.is_some()
            && api.scheme() == "http"
            && match api.host() {
                Some(url::Host::Ipv4(host)) => host.is_loopback(),
                Some(url::Host::Ipv6(host)) => host.is_loopback(),
                _ => false,
            };
        ensure!(
            (api.scheme() == "https" || mock_http) && no_credentials(&api),
            "Release API requires HTTPS (except a loopback test API)"
        );
        let mut config = Agent::config_builder()
            .https_only(!mock_http)
            .user_agent(format!("openbeans/{current}"))
            .timeout_global(Some(REQUEST_TIMEOUT));
        if mock_http {
            config = config.proxy(None).max_redirects(0);
        }
        Ok(Self {
            agent: config.build().into(),
            api,
            repo,
            current,
            binary,
            target: current_target(),
            mock_http,
        })
    }

    pub fn check(&self, tag: Option<&str>) -> Result<UpdateCheck> {
        let mut url = self.api.clone();
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| anyhow::anyhow!("Invalid release API path"))?;
        let (owner, repo) = self.repo.split_once('/').expect("validated repository");
        segments
            .pop_if_empty()
            .extend(["repos", owner, repo, "releases"]);
        if let Some(tag) = tag {
            version(tag)?;
            segments.extend(["tags", tag]);
        } else {
            segments.push("latest");
        }
        drop(segments);
        let result = self
            .agent
            .get(url.as_str())
            .header("Accept", "application/vnd.github+json")
            .call();
        let mut response = match result {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(404)) => match tag {
                Some(tag) => bail!("No release found for {tag} in {}", self.repo),
                None => bail!("No published stable release found in {}", self.repo),
            },
            Err(error) => return Err(error).context("Could not check GitHub releases"),
        };
        ensure!(
            response.status().is_success(),
            "Unexpected release HTTP status: {}",
            response.status()
        );
        let release: Release = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_json()
            .context("Invalid GitHub release response")?;
        ensure!(
            tag.is_none_or(|tag| tag == release.tag_name),
            "GitHub returned a different release tag"
        );
        let latest = version(&release.tag_name)?;
        let asset_name = self.target.map(|target| {
            let extension = if windows_target(target) {
                "zip"
            } else {
                "tar.gz"
            };
            format!(
                "{}-{}-{target}.{extension}",
                self.binary.name(),
                release.tag_name
            )
        });
        let asset_url = asset_name
            .as_deref()
            .map(|name| self.asset(&release.assets, name))
            .transpose()?
            .flatten();
        let checksums_url = self.asset(&release.assets, CHECKSUMS_NAME)?;
        let release_url = self.github_url(&release.html_url, true)?.into();
        let notes_summary = release
            .body
            .unwrap_or_default()
            .trim()
            .chars()
            .take(400)
            .collect();
        Ok(UpdateCheck {
            current_version: self.current.to_string(),
            latest_version: latest.to_string(),
            latest_tag: release.tag_name,
            update_available: latest.cmp_precedence(&self.current).is_gt(),
            release_url,
            published_at: release.published_at,
            notes_summary,
            asset_name,
            asset_url,
            checksums_url,
            binary: self.binary,
            target: self.target,
        })
    }

    fn asset(&self, assets: &[Asset], name: &str) -> Result<Option<String>> {
        let mut matches = assets.iter().filter(|asset| asset.name == name);
        let Some(asset) = matches.next() else {
            return Ok(None);
        };
        ensure!(matches.next().is_none(), "Duplicate release asset: {name}");
        Ok(Some(
            self.github_url(&asset.browser_download_url, false)?.into(),
        ))
    }

    fn github_url(&self, value: &str, page: bool) -> Result<Url> {
        let url = Url::parse(value).context("Invalid release URL")?;
        let github = url.scheme() == "https"
            && url.host_str() == Some("github.com")
            && url.port().is_none()
            && url
                .path()
                .strip_prefix('/')
                .and_then(|path| path.get(..self.repo.len()).zip(path.get(self.repo.len()..)))
                .is_some_and(|(repo, path)| {
                    repo.eq_ignore_ascii_case(&self.repo) && path.starts_with("/releases/")
                });
        ensure!(
            no_credentials(&url)
                && if self.mock_http && !page {
                    url.origin() == self.api.origin()
                } else {
                    github
                },
            "Unexpected release URL origin"
        );
        Ok(url)
    }

    fn get(&self, url: &str, timeout: Duration) -> Result<Response<Body>> {
        let url = self.github_url(url, false)?;
        let response = self
            .agent
            .get(url.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call()?;
        ensure!(
            response.status().is_success(),
            "Unexpected asset HTTP status: {}",
            response.status()
        );
        Ok(response)
    }
}

fn no_credentials(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none()
}

fn windows_target(target: &str) -> bool {
    target.ends_with("-windows-msvc")
}

pub fn check_latest_release(
    repo: Option<&str>,
    current_version: &str,
    api_base_override: Option<&str>,
    binary: Binary,
) -> Result<UpdateCheck> {
    ReleaseClient::new(repo, current_version, api_base_override, binary)?.check(None)
}

#[cfg(test)]
mod tests;
