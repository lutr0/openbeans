use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read},
};

use openbeans_core::{IncludePattern, Ledger, SourceFile, parser::include_matches};
use sha2::{Digest, Sha256};

/// Avoid reading unchanged files; verify changed metadata against the recorded hash.
pub fn check_source_changed(manifest: &[SourceFile]) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    for source in manifest {
        let metadata = match fs::metadata(&source.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() || metadata.len() != source.len {
            return Ok(true);
        }
        if let Some(previous) = source.modified
            && metadata.modified().ok() == Some(previous)
        {
            continue;
        }
        let mut file = match File::open(&source.path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        let mut hasher = Sha256::new();
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        let actual: [u8; 32] = hasher.finalize().into();
        if actual != source.sha256 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Report changes to recorded source files or include pattern matches.
pub fn check_manifest_changed(
    manifest: &[SourceFile],
    include_patterns: &[IncludePattern],
) -> io::Result<bool> {
    for include in include_patterns {
        let paths = include_matches(&include.pattern).map_err(io::Error::other)?;
        if paths != include.paths {
            return Ok(true);
        }
    }
    check_source_changed(manifest)
}

/// Also detect new or removed files that match a recorded include pattern.
pub fn check_ledger_source_changed(ledger: &Ledger) -> io::Result<bool> {
    check_manifest_changed(&ledger.manifest, &ledger.include_patterns)
}

#[cfg(test)]
mod tests {
    use std::{
        fs::FileTimes,
        time::{Duration, SystemTime},
    };

    use super::*;

    #[test]
    fn identical_touch_and_same_size_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.beancount");
        fs::write(&path, "2015-01-02 open Assets:Bank\n").unwrap();
        let ledger = openbeans_core::parse(&path);
        assert!(!check_source_changed(&ledger.manifest).unwrap());
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        File::open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(time))
            .unwrap();
        assert!(!check_source_changed(&ledger.manifest).unwrap());
        fs::write(&path, "2016-01-02 open Assets:Bank\n").unwrap();
        assert!(check_source_changed(&ledger.manifest).unwrap());
    }

    #[test]
    fn include_matches_change_without_existing_file_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.beancount");
        fs::create_dir(dir.path().join("years")).unwrap();
        let first = dir.path().join("years/2015.beancount");
        fs::write(&first, "2015-01-02 open Assets:Bank\n").unwrap();
        fs::write(&path, "include \"years/*.beancount\"\n").unwrap();
        let ledger = openbeans_core::parse(&path);
        assert!(!check_ledger_source_changed(&ledger).unwrap());
        let second = dir.path().join("years/2016.beancount");
        fs::write(&second, "2016-01-02 open Assets:Cash\n").unwrap();
        assert!(check_ledger_source_changed(&ledger).unwrap());
        fs::remove_file(second).unwrap();
        fs::remove_file(first).unwrap();
        assert!(check_source_changed(&ledger.manifest).unwrap());
    }
}
