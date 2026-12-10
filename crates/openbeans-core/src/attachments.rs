#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Document, Transaction};

/// Convenience alias matching Beancount document directive naming.
pub type DocumentDirective = Document;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentKind {
    Image,
    Pdf,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentStatus {
    Found,
    Missing,
    BlockedOutsideRoot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub kind: AttachmentKind,
    pub status: AttachmentStatus,
    pub label: String,
    pub raw_path: String,
    pub resolved_path: PathBuf,
    pub source: String,
}

/// Resolves all receipt and document attachments linked to `txn` via:
/// - Transaction metadata keys (`document`, `filename`, `receipt`, `attachment`, `proof`)
/// - Posting metadata keys (same keys)
/// - Matching `Document` directives (matching date and any posting account, or shared link)
///
/// Strictly validates that every canonicalized path remains inside `ledger_root`,
/// blocking `../` traversal and symlinks that escape the ledger directory.
pub fn resolve_transaction_attachments(
    ledger_root: &Path,
    txn: &Transaction,
    documents: &[DocumentDirective],
) -> Vec<AttachmentRef> {
    let canonical_root = fs::canonicalize(ledger_root).ok();
    let txn_dir = txn
        .span
        .file
        .parent()
        .filter(|p| !p.as_os_str().is_empty());

    let mut results = Vec::new();
    let mut seen: HashSet<(String, PathBuf, AttachmentStatus)> = HashSet::new();

    let mut push_candidate = |raw_path: &str, source: String, base_dir: Option<&Path>| {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return;
        }
        let attachment = resolve_single_attachment(
            ledger_root,
            canonical_root.as_deref(),
            base_dir,
            trimmed,
            source,
        );
        let dedup_key = (
            attachment.raw_path.clone(),
            attachment.resolved_path.clone(),
            attachment.status,
        );
        if seen.insert(dedup_key) {
            results.push(attachment);
        }
    };

    for (key, value) in &txn.metadata {
        if is_attachment_metadata_key(key) {
            push_candidate(value, format!("txn.metadata.{key}"), txn_dir);
        }
    }

    for (idx, posting) in txn.postings.iter().enumerate() {
        for (key, value) in &posting.metadata {
            if is_attachment_metadata_key(key) {
                push_candidate(
                    value,
                    format!("posting[{idx}].metadata.{key}"),
                    txn_dir,
                );
            }
        }
    }

    for doc in documents {
        let matches_date_and_account = doc.date == txn.date
            && txn
                .postings
                .iter()
                .any(|posting| posting.account == doc.account);
        let matches_link = !txn.links.is_empty()
            && doc
                .links
                .iter()
                .any(|doc_link| txn.links.iter().any(|txn_link| txn_link == doc_link));

        if matches_date_and_account || matches_link {
            let doc_dir = doc
                .span
                .file
                .parent()
                .filter(|p| !p.as_os_str().is_empty());
            push_candidate(&doc.filename, "document.directive".to_owned(), doc_dir);
        }
    }

    results
}

fn is_attachment_metadata_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "document" | "filename" | "receipt" | "attachment" | "proof"
    ) || lower.starts_with("document-")
        || lower.starts_with("document_")
        || lower.starts_with("receipt-")
        || lower.starts_with("receipt_")
        || lower.starts_with("attachment-")
        || lower.starts_with("attachment_")
        || lower.starts_with("proof-")
        || lower.starts_with("proof_")
}

fn classify_kind(path: &Path) -> AttachmentKind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some(
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "heic" | "heif"
            | "svg" | "avif",
        ) => AttachmentKind::Image,
        Some("pdf") => AttachmentKind::Pdf,
        _ => AttachmentKind::Other,
    }
}

fn extract_label(raw_path: &str) -> String {
    Path::new(raw_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(raw_path)
        .to_owned()
}

fn resolve_single_attachment(
    ledger_root: &Path,
    canonical_root: Option<&Path>,
    relative_base: Option<&Path>,
    raw_path: &str,
    source: String,
) -> AttachmentRef {
    let raw = Path::new(raw_path);
    let kind = classify_kind(raw);
    let label = extract_label(raw_path);

    let Some(canonical_root) = canonical_root else {
        return AttachmentRef {
            kind,
            status: AttachmentStatus::BlockedOutsideRoot,
            label,
            raw_path: raw_path.to_owned(),
            resolved_path: PathBuf::new(),
            source,
        };
    };

    // Build candidate path(s). Prefer `ledger_root.join(raw)` for relative paths,
    // falling back to `relative_base.join(raw)` if that exists and is inside root.
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        let from_root = ledger_root.join(raw);
        if from_root.exists() || fs::symlink_metadata(&from_root).is_ok() {
            from_root
        } else if let Some(base) = relative_base {
            let from_base = base.join(raw);
            if from_base.exists() || fs::symlink_metadata(&from_base).is_ok() {
                from_base
            } else {
                from_root
            }
        } else {
            from_root
        }
    };

    let (status, resolved_path) = validate_within_root(canonical_root, &candidate);

    AttachmentRef {
        kind,
        status,
        label,
        raw_path: raw_path.to_owned(),
        resolved_path,
        source,
    }
}

fn validate_within_root(canonical_root: &Path, candidate: &Path) -> (AttachmentStatus, PathBuf) {
    // 1. If the file or symlink target exists, canonicalize directly and check containment.
    if let Ok(canonical_target) = fs::canonicalize(candidate) {
        return if canonical_target.starts_with(canonical_root) {
            (AttachmentStatus::Found, canonical_target)
        } else {
            (AttachmentStatus::BlockedOutsideRoot, PathBuf::new())
        };
    }

    // 2. Handle broken symlinks explicitly: inspect the link target before declaring Missing.
    if let Ok(meta) = fs::symlink_metadata(candidate)
        && meta.file_type().is_symlink()
    {
        if let Ok(link_target) = fs::read_link(candidate) {
            let target_path = if link_target.is_absolute() {
                link_target
            } else {
                candidate
                    .parent()
                    .unwrap_or(canonical_root)
                    .join(link_target)
            };
            let normalized = normalize_lexical(&target_path);
            if !path_stays_inside_root(canonical_root, &normalized) {
                return (AttachmentStatus::BlockedOutsideRoot, PathBuf::new());
            }
            return (AttachmentStatus::Missing, normalized);
        }
        return (AttachmentStatus::BlockedOutsideRoot, PathBuf::new());
    }

    // 3. Target does not exist on disk. Walk up to the deepest existing ancestor,
    //    canonicalize it (to catch symlinks in parent directories), and join the
    //    remaining normalized components.
    let normalized = normalize_lexical(candidate);
    if !path_stays_inside_root(canonical_root, &normalized) {
        return (AttachmentStatus::BlockedOutsideRoot, PathBuf::new());
    }

    let mut remaining = Vec::new();
    let mut cursor = candidate.to_path_buf();
    loop {
        if let Ok(canonical_ancestor) = fs::canonicalize(&cursor) {
            if !canonical_ancestor.starts_with(canonical_root) {
                return (AttachmentStatus::BlockedOutsideRoot, PathBuf::new());
            }
            let mut full = canonical_ancestor;
            for part in remaining.into_iter().rev() {
                full.push(part);
            }
            let normalized_full = normalize_lexical(&full);
            if !normalized_full.starts_with(canonical_root) {
                return (AttachmentStatus::BlockedOutsideRoot, PathBuf::new());
            }
            return (AttachmentStatus::Missing, normalized_full);
        }
        if let Some(name) = cursor.file_name() {
            remaining.push(name.to_os_string());
        }
        if !cursor.pop() {
            return (AttachmentStatus::BlockedOutsideRoot, PathBuf::new());
        }
    }
}

fn path_stays_inside_root(canonical_root: &Path, normalized_candidate: &Path) -> bool {
    if normalized_candidate.starts_with(canonical_root) {
        return true;
    }
    // Also handle the case where `ledger_root` itself was a symlinked path before canonicalization:
    // check if `normalized_candidate` contains `..` escaping above root.
    if normalized_candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    // Try canonicalizing the longest existing prefix of `normalized_candidate`.
    let mut cursor = normalized_candidate.to_path_buf();
    loop {
        if let Ok(canon) = fs::canonicalize(&cursor) {
            return canon.starts_with(canonical_root);
        }
        if !cursor.pop() {
            return false;
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}
