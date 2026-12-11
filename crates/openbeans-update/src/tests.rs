use std::{
    fs,
    io::{self, Write},
    thread,
    time::Duration,
};

use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use sha2::{Digest, Sha256};
use tiny_http::{Header, Method, Response, Server};

use super::{Binary, InstallMode, ReleaseClient, is_newer_version};
use crate::install::checksum_for;

const UNIX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const TAG: &str = "v0.2.10";
const PAGE: &str = "https://github.com/example/project/releases/tag/v0.2.10";
const NEW: &[u8] = b"#!/bin/sh\nprintf '%s\\n' 'openbeans 0.2.10'\n";
const OLD: &[u8] = b"old executable";

#[test]
fn semver_uses_precedence_not_lexical_or_build_order() {
    for (current, latest) in [
        ("0.2.1", "0.2.2"),
        ("0.2.2", "v0.2.10"),
        ("0.2.10-rc.2", "0.2.10-rc.10"),
        ("0.2.10-rc.10", "0.2.10"),
        ("0.9.9", "1.0.0"),
        ("0.2.9", "0.3.0"),
    ] {
        assert!(is_newer_version(current, latest), "{current} < {latest}");
        assert!(!is_newer_version(latest, current), "{latest} >= {current}");
    }
    for (current, latest) in [
        ("0.2.2", "v0.2.2"),
        ("0.2.2+a", "0.2.2+b"),
        ("0.2.2", "0.02.3"),
        ("invalid", "1.0.0"),
    ] {
        assert!(!is_newer_version(current, latest));
    }
}

#[test]
fn checksum_must_be_valid_unambiguous_and_for_the_exact_asset() {
    let hash = "Ab".repeat(32);
    let name = "openbeans-v0.2.10-x86_64-unknown-linux-gnu.tar.gz";
    let text = format!("{hash}  {name}.bak\r\n{hash} *{name}\r\n");
    assert_eq!(checksum_for(&text, name).unwrap(), [0xab; 32]);
    for text in [
        format!("{hash}  {name}.bak"),
        format!("1234  {name}"),
        format!("{hash}  {name}\n{hash}  {name}"),
        format!("{hash} {name}"),
    ] {
        assert!(checksum_for(&text, name).is_err(), "{text}");
    }
}

#[test]
fn latest_check_reads_only_metadata_and_selects_the_desktop_asset() {
    let fixture = Fixture::new(Binary::Desktop, UNIX);
    let client = fixture.client();
    let worker = fixture.serve(None, Payload::MetadataOnly);
    let release = client.check(None).unwrap();
    worker.join().unwrap();
    assert_eq!(release.current_version, "0.2.2");
    assert_eq!(release.latest_version, "0.2.10");
    assert!(release.update_available);
    assert_eq!(release.latest_tag, TAG);
    assert_eq!(release.release_url, PAGE);
    assert_eq!(
        release.published_at.as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    assert_eq!(release.notes_summary, "Example release notes");
    assert_eq!(
        release.asset_name.as_deref(),
        Some("openbeans-desktop-v0.2.10-x86_64-unknown-linux-gnu.tar.gz")
    );
    assert!(release.can_install());
}

#[cfg(unix)]
#[test]
fn installs_verified_tar_and_leaves_an_existing_handle_on_old_bytes() {
    let fixture = Fixture::new(Binary::Cli, UNIX);
    let client = fixture.client();
    let payload = Payload::Verified(tarball(b"openbeans", false));
    let worker = fixture.serve(Some(TAG), payload);
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("openbeans");
    fs::write(&executable, OLD).unwrap();
    let mut previous = fs::File::open(&executable).unwrap();
    let release = client.check(Some(TAG)).unwrap();
    client
        .install_update(&release, &executable, InstallMode::Replace)
        .unwrap();
    worker.join().unwrap();
    assert_eq!(fs::read(&executable).unwrap(), NEW);
    assert_eq!(io::read_to_string(&mut previous).unwrap().as_bytes(), OLD);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(&executable).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[test]
fn verifies_windows_zip_without_executing_it() {
    let fixture = Fixture::new(Binary::Cli, WINDOWS);
    let client = fixture.client();
    let worker = fixture.serve(None, Payload::Verified(zip_file("openbeans.exe")));
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("openbeans.exe");
    let release = client.check(None).unwrap();
    client
        .install_update(&release, &executable, InstallMode::VerifyOnly)
        .unwrap();
    worker.join().unwrap();
    assert!(!executable.exists());
}

#[test]
fn dry_run_verifies_asset_without_creating_an_executable_directory() {
    let fixture = Fixture::new(Binary::Cli, UNIX);
    let client = fixture.client();
    let worker = fixture.serve(None, Payload::Verified(tarball(b"openbeans", false)));
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("absent/openbeans");
    let release = client.check(None).unwrap();
    client
        .install_update(&release, &executable, InstallMode::VerifyOnly)
        .unwrap();
    worker.join().unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn bad_releases_never_modify_the_existing_executable() {
    for (target, payload, expected) in [
        (UNIX, Payload::MissingAsset, "No prebuilt openbeans binary"),
        (UNIX, Payload::MissingChecksums, "has no SHA256SUMS.txt"),
        (
            UNIX,
            Payload::ChecksumsNotFound,
            "Could not download SHA256SUMS.txt",
        ),
        (UNIX, Payload::Tampered, "SHA-256 mismatch"),
        (
            UNIX,
            Payload::Verified(tarball(b"../openbeans", false)),
            "Expected one regular file",
        ),
        (
            UNIX,
            Payload::Verified(tarball(b"openbeans", true)),
            "unexpected additional entries",
        ),
        (
            UNIX,
            Payload::Verified(truncated_tarball()),
            "does not contain the declared binary size",
        ),
        (
            WINDOWS,
            Payload::Verified(zip_file("../openbeans.exe")),
            "Expected one regular file",
        ),
    ] {
        let fixture = Fixture::new(Binary::Cli, target);
        let client = fixture.client();
        let worker = fixture.serve(None, payload);
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("openbeans");
        fs::write(&executable, OLD).unwrap();
        let release = client.check(None).unwrap();
        let error = client
            .install_update(&release, &executable, InstallMode::Replace)
            .unwrap_err();
        worker.join().unwrap();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert_eq!(fs::read(&executable).unwrap(), OLD);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn verified_archive_with_wrong_version_does_not_replace_the_executable() {
    let fixture = Fixture::new(Binary::Cli, UNIX);
    let client = fixture.client();
    let worker = fixture.serve(
        None,
        Payload::Verified(tarball_with_binary(
            b"openbeans",
            false,
            b"#!/bin/sh\necho openbeans 0.0.0\n",
        )),
    );
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("openbeans");
    fs::write(&executable, OLD).unwrap();
    let release = client.check(None).unwrap();
    let error = client
        .install_update(&release, &executable, InstallMode::Replace)
        .unwrap_err();
    worker.join().unwrap();
    assert!(
        error
            .to_string()
            .contains("could not report the expected version")
    );
    assert_eq!(fs::read(&executable).unwrap(), OLD);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

fn tarball(path: &[u8], extra_entry: bool) -> Vec<u8> {
    tarball_with_binary(path, extra_entry, NEW)
}

fn tarball_with_binary(path: &[u8], extra_entry: bool, binary: &[u8]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o600);
    header.set_size(binary.len() as u64);
    // Write the raw path to construct deliberately invalid archives for the rejection test.
    header.as_mut_bytes()[..path.len()].copy_from_slice(path);
    header.set_cksum();
    tar.append(&header, binary).unwrap();
    if extra_entry {
        tar.append(&header, binary).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn truncated_tarball() -> Vec<u8> {
    let mut header = tar::Header::new_ustar();
    header.set_path("openbeans").unwrap();
    header.set_size(NEW.len() as u64);
    header.set_cksum();
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(header.as_bytes()).unwrap();
    gzip.write_all(&NEW[..4]).unwrap();
    gzip.finish().unwrap()
}

fn zip_file(path: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    zip.start_file(
        path,
        zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated),
    )
    .unwrap();
    zip.write_all(NEW).unwrap();
    zip.finish().unwrap().into_inner()
}

enum Payload {
    MetadataOnly,
    Verified(Vec<u8>),
    Tampered,
    MissingAsset,
    MissingChecksums,
    ChecksumsNotFound,
}

struct Fixture {
    server: Server,
    base: String,
    binary: Binary,
    target: &'static str,
}

impl Fixture {
    fn new(binary: Binary, target: &'static str) -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        Self {
            server,
            base,
            binary,
            target,
        }
    }

    fn client(&self) -> ReleaseClient {
        let mut client = ReleaseClient::new(
            Some("example/project"),
            "0.2.2",
            Some(&self.base),
            self.binary,
        )
        .unwrap();
        client.target = Some(self.target);
        client
    }

    fn serve(self, tag: Option<&str>, payload: Payload) -> thread::JoinHandle<()> {
        let path = format!(
            "/repos/example/project/releases/{}",
            tag.map_or_else(|| "latest".to_owned(), |tag| format!("tags/{tag}"))
        );
        thread::spawn(move || {
            let extension = if self.target == WINDOWS {
                "zip"
            } else {
                "tar.gz"
            };
            let asset = format!("{}-{TAG}-{}.{extension}", self.binary.name(), self.target);
            let item = |name: &str| json!({"name": name, "browser_download_url": format!("{}/files/{name}", self.base)});
            let mut assets = Vec::new();
            if !matches!(payload, Payload::MissingAsset) {
                assets.push(item(&asset));
            }
            if !matches!(payload, Payload::MissingChecksums) {
                assets.push(item("SHA256SUMS.txt"));
            }
            let metadata = json!({
                "tag_name": TAG, "html_url": PAGE, "body": "  Example release notes  ",
                "published_at": "2026-01-01T00:00:00Z", "assets": assets,
            });
            send(&self.server, &path, 200, metadata.to_string().into_bytes());
            let (checked, tampered) = match payload {
                Payload::Verified(bytes) => (bytes, false),
                Payload::Tampered => (tarball(b"openbeans", false), true),
                Payload::ChecksumsNotFound => {
                    send(&self.server, "/files/SHA256SUMS.txt", 404, vec![]);
                    return;
                }
                _ => return,
            };
            send(
                &self.server,
                "/files/SHA256SUMS.txt",
                200,
                format!("{:x}  {asset}\n", Sha256::digest(&checked)).into_bytes(),
            );
            let downloaded = if tampered {
                b"tampered archive".to_vec()
            } else {
                checked
            };
            send(&self.server, &format!("/files/{asset}"), 200, downloaded);
        })
    }
}

fn send(server: &Server, path: &str, status: u16, body: Vec<u8>) {
    let request = server
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .expect("expected updater HTTP request");
    assert_eq!(request.method(), &Method::Get);
    assert_eq!(request.url(), path);
    assert!(
        request
            .headers()
            .iter()
            .any(|h| h.field.equiv("User-Agent") && h.value.as_str() == "openbeans/0.2.2")
    );
    request
        .respond(
            Response::from_data(body)
                .with_status_code(status)
                .with_header(Header::from_bytes("Content-Type", "application/json").unwrap()),
        )
        .unwrap();
}
