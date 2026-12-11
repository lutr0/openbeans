use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tempfile::TempPath;

use super::{REQUEST_TIMEOUT, ReleaseClient, UpdateCheck, windows_target};

const MAX_ARCHIVE: u64 = 256 * 1024 * 1024;
const MAX_BINARY: u64 = 512 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy)]
pub enum InstallMode {
    Replace,
    VerifyOnly,
}

#[derive(Debug)]
pub enum InstallOutcome {
    Verified,
    Replaced,
    #[cfg(windows)]
    Scheduled,
}

#[cfg(windows)]
mod windows;

impl ReleaseClient {
    pub fn install_update(
        &self,
        release: &UpdateCheck,
        executable: &Path,
        mode: InstallMode,
    ) -> Result<InstallOutcome> {
        ensure!(
            release.binary == self.binary && release.target == self.target,
            "Release does not match this executable"
        );
        let (Some(name), Some(asset), Some(checksums)) = (
            &release.asset_name,
            &release.asset_url,
            &release.checksums_url,
        ) else {
            bail!("{}", release.install_hint());
        };
        let mut response = self
            .get(checksums, REQUEST_TIMEOUT)
            .context("Could not download SHA256SUMS.txt")?;
        let text = response
            .body_mut()
            .with_config()
            .limit(128 * 1024)
            .read_to_string()
            .context("Could not read SHA256SUMS.txt")?;
        let expected = checksum_for(&text, name)?;
        let body = self
            .get(asset, DOWNLOAD_TIMEOUT)
            .with_context(|| format!("Could not download {name}"))?
            .into_body();
        let mut archive = verified_archive(body.into_reader(), expected)
            .with_context(|| format!("Could not verify {name}"))?;

        let target = self.target.expect("a selected release asset has a target");
        let extract = |archive: &mut File, output: &mut dyn Write| {
            if windows_target(target) {
                extract_zip(archive, &format!("{}.exe", self.binary.name()), output)
            } else {
                extract_tar(archive, self.binary.name(), output)
            }
            .with_context(|| format!("Invalid binary archive {name}"))
        };
        if matches!(mode, InstallMode::VerifyOnly) {
            extract(&mut archive, &mut io::sink())?;
            return Ok(InstallOutcome::Verified);
        }
        let parent = executable
            .parent()
            .context("Executable has no parent directory")?;
        let mut staged = tempfile::Builder::new()
            .suffix(std::env::consts::EXE_SUFFIX)
            .tempfile_in(parent)
            .with_context(|| format!("Cannot stage an update in {}", parent.display()))?;
        extract(&mut archive, staged.as_file_mut())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            staged
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        staged
            .as_file()
            .sync_all()
            .context("Could not sync the staged executable")?;
        let staged = staged.into_temp_path();
        let output = Command::new(staged.as_os_str())
            .arg("--version")
            .output()
            .context(
                "The verified executable cannot run on this system. Rebuild OpenBeans from source.",
            )?;
        let expected = format!("{} {}", self.binary.name(), release.latest_version);
        ensure!(
            output.status.success()
                && std::str::from_utf8(&output.stdout)
                    .is_ok_and(|version| version.trim() == expected),
            "The verified executable could not report the expected version ({expected}). Rebuild OpenBeans from source."
        );
        replace(staged, executable)
            .with_context(|| format!("Could not replace {}", executable.display()))
    }
}

pub(super) fn checksum_for(text: &str, name: &str) -> Result<[u8; 32]> {
    let mut result = None;
    for line in text.lines() {
        let Some((digest, filename)) = line.split_once(' ') else {
            continue;
        };
        if filename.strip_prefix([' ', '*']) != Some(name) {
            continue;
        }
        ensure!(result.is_none(), "Duplicate checksum for {name}");
        let mut bytes = [0; 32];
        hex::decode_to_slice(digest, &mut bytes)
            .with_context(|| format!("Invalid SHA-256 for {name}"))?;
        result = Some(bytes);
    }
    result.with_context(|| format!("No SHA-256 checksum for {name}"))
}

fn verified_archive(body: impl Read, expected: [u8; 32]) -> Result<File> {
    let mut reader = body.take(MAX_ARCHIVE + 1);
    let mut file = tempfile::tempfile()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        ensure!(
            reader.limit() != 0,
            "Release archive exceeds the size limit"
        );
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
    }
    ensure!(
        hasher.finalize()[..] == expected,
        "SHA-256 mismatch; executable was not touched"
    );
    file.rewind()?;
    Ok(file)
}

fn extract_tar(file: &File, binary: &str, output: &mut dyn Write) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(file).take(MAX_BINARY + 1024 * 1024));
    let mut entries = archive.entries()?.raw(true);
    {
        let mut entry = entries.next().context("Empty archive")??;
        ensure!(
            entry.path_bytes() == binary.as_bytes() && entry.header().entry_type().is_file(),
            "Expected one regular file named {binary} at archive root"
        );
        let size = entry.size();
        copy_binary(&mut entry, size, output)?;
    }
    ensure!(
        entries.next().is_none(),
        "Archive contains unexpected additional entries"
    );
    // Drain tar padding: this also checks the gzip trailer even if tar ended sooner.
    let mut reader = archive.into_inner();
    io::copy(&mut reader, &mut io::sink())?;
    ensure!(
        reader.limit() > 0,
        "Decompressed archive exceeds the size limit"
    );
    Ok(())
}

fn extract_zip(file: &File, binary: &str, output: &mut dyn Write) -> Result<()> {
    let mut archive = zip::ZipArchive::new(file)?;
    ensure!(
        archive.len() == 1,
        "Expected exactly one entry in the ZIP archive"
    );
    let mut entry = archive.by_index(0)?;
    ensure!(
        entry.name_raw() == binary.as_bytes() && entry.is_file() && !entry.is_symlink(),
        "Expected one regular file named {binary} at archive root"
    );
    let size = entry.size();
    copy_binary(&mut entry, size, output)
}

fn copy_binary(input: &mut impl Read, size: u64, output: &mut dyn Write) -> Result<()> {
    ensure!(
        (1..=MAX_BINARY).contains(&size),
        "Release binary is empty or exceeds the size limit"
    );
    ensure!(
        io::copy(&mut input.take(size + 1), output)? == size,
        "Release archive does not contain the declared binary size"
    );
    Ok(())
}

fn replace(staged: TempPath, destination: &Path) -> Result<InstallOutcome> {
    match staged.persist(destination) {
        Ok(()) => Ok(InstallOutcome::Replaced),
        #[cfg(windows)]
        Err(error) if matches!(error.error.raw_os_error(), Some(5 | 32)) => {
            let mut staged = error.path;
            windows::replace_after_exit(&staged, destination, std::process::id())?;
            staged.disable_cleanup(true);
            Ok(InstallOutcome::Scheduled)
        }
        Err(error) => Err(error.error.into()),
    }
}
