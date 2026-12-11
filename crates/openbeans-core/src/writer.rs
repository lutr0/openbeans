#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::booker::book;
use crate::model::{AccountType, Severity, SourceSpan};
use crate::parser::parse_text;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum WriterError {
    #[error("failed I/O on {}: {source}", file_label(.path))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("draft validation failed: {0}")]
    Validation(String),
    #[error(
        "file conflict on {}: expected sha256 {expected_sha256}, found {actual_sha256}", file_label(.path)
    )]
    Conflict {
        path: PathBuf,
        expected_sha256: String,
        actual_sha256: String,
    },
    #[error("source span mismatch in {} at line {line}: {reason}", file_label(.path))]
    SpanMismatch {
        path: PathBuf,
        line: usize,
        reason: String,
    },
    #[error("invalid transaction flag {0:?}")]
    InvalidFlag(char),
    #[error("invalid Beancount account name {0:?}")]
    InvalidAccount(String),
    #[error("modified file failed parse validation: {0:?}")]
    ParseValidationFailed(Vec<String>),
}

/// A single posting in a transaction draft to be formatted and validated.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPosting {
    pub account: String,
    pub amount: Option<String>,
    pub commodity: Option<String>,
    pub cost: Option<String>,
    pub price: Option<String>,
    #[serde(default)]
    pub flag: Option<char>,
    #[serde(default)]
    pub metadata: Vec<(String, String)>,
}

/// A structured Beancount transaction draft before formatting and writing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewTransactionDraft {
    pub date: NaiveDate,
    pub flag: char,
    pub payee: Option<String>,
    pub narration: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    pub postings: Vec<DraftPosting>,
    #[serde(default)]
    pub metadata: Vec<(String, String)>,
}

/// Hash-checked preview of a pending edit to a canonical `.beancount` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEditPreview {
    pub target_file: PathBuf,
    pub expected_sha256: String,
    pub unified_diff: String,
    pub resulting_content: String,
}

/// Receipt returned after an atomic, hash-checked commit succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitReceipt {
    pub target_file: PathBuf,
    pub previous_sha256: String,
    pub new_sha256: String,
    pub bytes_written: usize,
}

/// Computes the lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

impl NewTransactionDraft {
    /// Formats idiomatic Beancount syntax and verifies via `parser` + `booker`
    /// that the formatted transaction parses and balances cleanly (allowing at
    /// most one interpolated posting).
    pub fn validate_and_format(&self) -> Result<String, WriterError> {
        if !matches!(self.flag, '*' | '!') {
            return Err(WriterError::InvalidFlag(self.flag));
        }
        if self.postings.len() < 2 {
            return Err(WriterError::Validation(
                "a transaction must contain at least 2 postings".to_owned(),
            ));
        }

        let mut interpolated_count = 0usize;
        for (idx, posting) in self.postings.iter().enumerate() {
            if !is_valid_account(&posting.account) {
                return Err(WriterError::InvalidAccount(posting.account.clone()));
            }
            if let Some(flag) = posting.flag
                && !is_valid_flag(flag)
            {
                return Err(WriterError::InvalidFlag(flag));
            }
            match (&posting.amount, &posting.commodity) {
                (Some(amount), Some(commodity)) => {
                    if amount.trim().is_empty() {
                        return Err(WriterError::Validation(format!(
                            "posting {idx} has an empty amount string"
                        )));
                    }
                    if commodity.trim().is_empty() {
                        return Err(WriterError::Validation(format!(
                            "posting {idx} has an empty commodity"
                        )));
                    }
                }
                (None, None) => {
                    interpolated_count += 1;
                }
                (Some(_), None) => {
                    return Err(WriterError::Validation(format!(
                        "posting {idx} specifies an amount without a commodity"
                    )));
                }
                (None, Some(commodity)) if !commodity.trim().is_empty() => {
                    return Err(WriterError::Validation(format!(
                        "posting {idx} specifies a commodity without an amount"
                    )));
                }
                (None, Some(_)) => {
                    interpolated_count += 1;
                }
            }
            for (key, _) in &posting.metadata {
                if !is_valid_metadata_key(key) {
                    return Err(WriterError::Validation(format!(
                        "invalid posting metadata key {key:?}"
                    )));
                }
            }
        }

        if interpolated_count > 1 {
            return Err(WriterError::Validation(format!(
                "transaction has {interpolated_count} interpolated postings (at most 1 allowed)"
            )));
        }

        for (key, _) in &self.metadata {
            if !is_valid_metadata_key(key) {
                return Err(WriterError::Validation(format!(
                    "invalid transaction metadata key {key:?}"
                )));
            }
        }

        let mut out = String::new();
        let _ = write!(out, "{} {}", self.date.format("%Y-%m-%d"), self.flag);
        if let Some(payee) = self.payee.as_deref().filter(|p| !p.is_empty()) {
            let _ = write!(
                out,
                " \"{}\" \"{}\"",
                escape_beancount_str(payee),
                escape_beancount_str(&self.narration)
            );
        } else {
            let _ = write!(out, " \"{}\"", escape_beancount_str(&self.narration));
        }
        for tag in &self.tags {
            let clean = tag.strip_prefix('#').unwrap_or(tag);
            if !is_valid_marker(clean) {
                return Err(WriterError::Validation(format!("invalid tag {tag:?}")));
            }
            let _ = write!(out, " #{clean}");
        }
        for link in &self.links {
            let clean = link.strip_prefix('^').unwrap_or(link);
            if !is_valid_marker(clean) {
                return Err(WriterError::Validation(format!("invalid link {link:?}")));
            }
            let _ = write!(out, " ^{clean}");
        }
        out.push('\n');

        for (key, value) in &self.metadata {
            let _ = writeln!(out, "  {key}: \"{}\"", escape_beancount_str(value));
        }

        const TARGET_AMOUNT_COL: usize = 52;
        for posting in &self.postings {
            let mut prefix = String::from("  ");
            if let Some(flag) = posting.flag {
                prefix.push(flag);
                prefix.push(' ');
            }
            prefix.push_str(&posting.account);

            if let (Some(amount), Some(commodity)) = (&posting.amount, &posting.commodity) {
                let amount_trimmed = amount.trim();
                let commodity_trimmed = commodity.trim();
                let mut rhs = format!("{amount_trimmed} {commodity_trimmed}");
                if let Some(cost) = posting
                    .cost
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if cost.starts_with('{') && cost.ends_with('}') {
                        let _ = write!(rhs, " {cost}");
                    } else {
                        let _ = write!(rhs, " {{{cost}}}");
                    }
                }
                if let Some(price) = posting
                    .price
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if price.starts_with('@') {
                        let _ = write!(rhs, " {price}");
                    } else {
                        let _ = write!(rhs, " @ {price}");
                    }
                }
                let pad = TARGET_AMOUNT_COL
                    .saturating_sub(prefix.len() + amount_trimmed.len())
                    .max(2);
                out.push_str(&prefix);
                for _ in 0..pad {
                    out.push(' ');
                }
                out.push_str(&rhs);
                out.push('\n');
            } else {
                out.push_str(&prefix);
                out.push('\n');
            }

            for (key, value) in &posting.metadata {
                let _ = writeln!(out, "    {key}: \"{}\"", escape_beancount_str(value));
            }
        }

        // Verify via openbeans_core::parser + booker.
        let mut ledger = parse_text(Path::new("<draft>.beancount"), &out);
        book(&mut ledger);
        let errors: Vec<String> = ledger
            .diagnostics
            .iter()
            .filter(|diag| diag.severity == Severity::Error)
            .map(|diag| diag.message.clone())
            .collect();
        if !errors.is_empty() {
            return Err(WriterError::Validation(errors.join("; ")));
        }
        let txn_count = ledger.transactions().count();
        if txn_count != 1 {
            return Err(WriterError::Validation(format!(
                "expected 1 parsed transaction, got {txn_count}"
            )));
        }
        Ok(out)
    }
}

/// Generates a hash-checked preview for appending a single validated transaction.
pub fn preview_append_transaction(
    target_file: &Path,
    draft: &NewTransactionDraft,
) -> Result<FileEditPreview, WriterError> {
    preview_append_batch(target_file, std::slice::from_ref(draft))
}

/// Generates a hash-checked preview for appending a batch of validated transactions.
pub fn preview_append_batch(
    target_file: &Path,
    drafts: &[NewTransactionDraft],
) -> Result<FileEditPreview, WriterError> {
    let mut formatted = Vec::with_capacity(drafts.len());
    for draft in drafts {
        formatted.push(draft.validate_and_format()?);
    }

    let original_bytes = fs::read(target_file).map_err(|source| WriterError::Io {
        path: target_file.to_path_buf(),
        source,
    })?;
    let expected_sha256 = sha256_hex(&original_bytes);
    let original_text = String::from_utf8(original_bytes).map_err(|err| {
        WriterError::Validation(format!(
            "target file {} is not valid UTF-8: {err}",
            target_file.display()
        ))
    })?;

    let mut resulting = original_text.clone();
    if !formatted.is_empty() {
        let eol = detect_line_ending(&original_text);
        if !resulting.is_empty() {
            if !resulting.ends_with('\n') {
                resulting.push_str(eol);
            }
            if !resulting.ends_with("\n\n") && !resulting.ends_with("\r\n\r\n") {
                resulting.push_str(eol);
            }
        }
        for (idx, snippet) in formatted.iter().enumerate() {
            if idx > 0 {
                resulting.push_str(eol);
            }
            if eol == "\r\n" {
                resulting.push_str(&snippet.replace('\n', "\r\n"));
            } else {
                resulting.push_str(snippet);
            }
        }
    }

    let unified_diff = build_unified_diff(target_file, &original_text, &resulting);
    Ok(FileEditPreview {
        target_file: target_file.to_path_buf(),
        expected_sha256,
        unified_diff,
        resulting_content: resulting,
    })
}

/// Generates a hash-checked preview that patches ONLY the exact transaction flag
/// character on the transaction header line, preserving every other byte,
/// comment, whitespace, and line ending in the file.
pub fn preview_patch_transaction_flag(
    span: &SourceSpan,
    new_flag: char,
) -> Result<FileEditPreview, WriterError> {
    if !is_valid_flag(new_flag) {
        return Err(WriterError::InvalidFlag(new_flag));
    }
    let (original_text, expected_sha256, block_start, block_end) = load_and_verify_span(span)?;
    let block = &original_text[block_start..block_end];
    let header_end = block.find('\n').map_or(block.len(), |i| i + 1);
    let header_line = &block[..header_end];

    let (flag_start, flag_end) =
        find_header_flag_range(header_line, span.line == 1).ok_or_else(|| {
            WriterError::SpanMismatch {
                path: span.file.clone(),
                line: span.line,
                reason: "could not locate transaction flag token on header line".to_owned(),
            }
        })?;

    let abs_start = block_start + flag_start;
    let abs_end = block_start + flag_end;

    let mut resulting = String::with_capacity(original_text.len());
    resulting.push_str(&original_text[..abs_start]);
    resulting.push(new_flag);
    resulting.push_str(&original_text[abs_end..]);

    let unified_diff = build_unified_diff(&span.file, &original_text, &resulting);
    Ok(FileEditPreview {
        target_file: span.file.clone(),
        expected_sha256,
        unified_diff,
        resulting_content: resulting,
    })
}

/// Generates a hash-checked preview for inline triage categorization, patching
/// any combination of transaction flag, narration, and specific posting accounts
/// (by 0-based posting index) while preserving untouched bytes, comments, and
/// indentation.
pub fn preview_patch_transaction_fields(
    span: &SourceSpan,
    new_flag: Option<char>,
    new_narration: Option<&str>,
    posting_account_replacements: &[(usize, String)],
) -> Result<FileEditPreview, WriterError> {
    if let Some(flag) = new_flag
        && !is_valid_flag(flag)
    {
        return Err(WriterError::InvalidFlag(flag));
    }
    for (_, account) in posting_account_replacements {
        if !is_valid_account(account) {
            return Err(WriterError::InvalidAccount(account.clone()));
        }
    }

    let (original_text, expected_sha256, block_start, block_end) = load_and_verify_span(span)?;
    let block = &original_text[block_start..block_end];

    // Collect non-overlapping byte-range edits relative to `block`.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    let (header_len, _) = logical_line_span(block);
    let header = &block[..header_len];

    if let Some(flag) = new_flag {
        let (flag_start, flag_end) =
            find_header_flag_range(header, span.line == 1).ok_or_else(|| {
                WriterError::SpanMismatch {
                    path: span.file.clone(),
                    line: span.line,
                    reason: "could not locate transaction flag token on header line".to_owned(),
                }
            })?;
        edits.push((flag_start, flag_end, flag.to_string()));
    }

    if let Some(narration) = new_narration {
        let quoted_ranges = find_header_quoted_ranges(header, span.line == 1);
        let replacement = format!("\"{}\"", escape_beancount_str(narration));
        match quoted_ranges.as_slice() {
            [_, (start, end), ..] => {
                // Both payee and narration exist: patch the second string (narration).
                edits.push((*start, *end, replacement));
            }
            [(start, end)] => {
                // Only narration exists: patch it directly.
                edits.push((*start, *end, replacement));
            }
            [] => {
                // No quoted strings yet: insert right after the flag token.
                let (_, flag_end) =
                    find_header_flag_range(header, span.line == 1).ok_or_else(|| {
                        WriterError::SpanMismatch {
                            path: span.file.clone(),
                            line: span.line,
                            reason: "could not locate transaction flag token to insert narration"
                                .to_owned(),
                        }
                    })?;
                edits.push((flag_end, flag_end, format!(" {replacement}")));
            }
        }
    }

    if !posting_account_replacements.is_empty() {
        let posting_account_ranges = find_posting_account_ranges(block, header_len);
        for (posting_idx, new_account) in posting_account_replacements {
            let &(acct_start, acct_end) =
                posting_account_ranges.get(*posting_idx).ok_or_else(|| {
                    WriterError::SpanMismatch {
                        path: span.file.clone(),
                        line: span.line,
                        reason: format!(
                            "posting index {posting_idx} out of bounds (found {} postings)",
                            posting_account_ranges.len()
                        ),
                    }
                })?;
            edits.push((acct_start, acct_end, new_account.clone()));
        }
    }

    // Sort descending by start offset (then end offset) so we apply cleanly from back to front.
    edits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for pair in edits.windows(2) {
        let later = &pair[0];
        let earlier = &pair[1];
        if earlier.1 > later.0 {
            return Err(WriterError::Validation(
                "conflicting overlapping field edits in transaction".to_owned(),
            ));
        }
    }

    let mut patched_block = block.to_owned();
    for (start, end, replacement) in edits {
        patched_block.replace_range(start..end, &replacement);
    }

    let mut resulting =
        String::with_capacity(original_text.len() - block.len() + patched_block.len());
    resulting.push_str(&original_text[..block_start]);
    resulting.push_str(&patched_block);
    resulting.push_str(&original_text[block_end..]);

    let unified_diff = build_unified_diff(&span.file, &original_text, &resulting);
    Ok(FileEditPreview {
        target_file: span.file.clone(),
        expected_sha256,
        unified_diff,
        resulting_content: resulting,
    })
}

/// Atomically commits a hash-checked preview to disk:
/// 1. Re-reads `target_file` and verifies SHA-256 matches `preview.expected_sha256`.
/// 2. Validates `preview.resulting_content` parses cleanly with zero parse errors.
/// 3. Writes to a sibling temporary file in the same directory, fsyncs, and
///    atomically renames over `target_file`.
pub fn commit_preview(preview: &FileEditPreview) -> Result<CommitReceipt, WriterError> {
    let current_bytes = fs::read(&preview.target_file).map_err(|source| WriterError::Io {
        path: preview.target_file.clone(),
        source,
    })?;
    let actual_sha256 = sha256_hex(&current_bytes);
    if actual_sha256 != preview.expected_sha256 {
        return Err(WriterError::Conflict {
            path: preview.target_file.clone(),
            expected_sha256: preview.expected_sha256.clone(),
            actual_sha256,
        });
    }

    // Validate the resulting file parses cleanly before touching disk.
    let parsed = parse_text(&preview.target_file, &preview.resulting_content);
    let parse_errors: Vec<String> = parsed
        .diagnostics
        .iter()
        .filter(|diag| diag.severity == Severity::Error)
        .map(|diag| format!("line {}: {}", diag.span.line, diag.message))
        .collect();
    if !parse_errors.is_empty() {
        return Err(WriterError::ParseValidationFailed(parse_errors));
    }

    let parent = preview
        .target_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp_path = create_sibling_temp_path(parent, &preview.target_file);

    let mut guard = TempFileGuard {
        path: Some(tmp_path.clone()),
    };

    let bytes = preview.resulting_content.as_bytes();
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|source| WriterError::Io {
                path: tmp_path.clone(),
                source,
            })?;
        file.write_all(bytes).map_err(|source| WriterError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.sync_all().map_err(|source| WriterError::Io {
            path: tmp_path.clone(),
            source,
        })?;
    }

    // Preserve file permissions if readable.
    if let Ok(meta) = fs::metadata(&preview.target_file) {
        let _ = fs::set_permissions(&tmp_path, meta.permissions());
    }

    fs::rename(&tmp_path, &preview.target_file).map_err(|source| WriterError::Io {
        path: preview.target_file.clone(),
        source,
    })?;
    guard.disarm();

    let new_sha256 = sha256_hex(bytes);
    Ok(CommitReceipt {
        target_file: preview.target_file.clone(),
        previous_sha256: actual_sha256,
        new_sha256,
        bytes_written: bytes.len(),
    })
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn create_sibling_temp_path(parent: &Path, target_file: &Path) -> PathBuf {
    let stem = target_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("ledger.beancount");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{stem}.openbeans-tmp-{pid}-{nanos}-{seq}"))
}

fn load_and_verify_span(span: &SourceSpan) -> Result<(String, String, usize, usize), WriterError> {
    if span.line == 0 || span.end_line < span.line {
        return Err(WriterError::SpanMismatch {
            path: span.file.clone(),
            line: span.line,
            reason: format!("invalid span line range {}..={}", span.line, span.end_line),
        });
    }
    let bytes = fs::read(&span.file).map_err(|source| WriterError::Io {
        path: span.file.clone(),
        source,
    })?;
    let sha256 = sha256_hex(&bytes);
    let text = String::from_utf8(bytes).map_err(|err| {
        WriterError::Validation(format!(
            "target file {} is not valid UTF-8: {err}",
            span.file.display()
        ))
    })?;

    let (start, end) =
        line_range_byte_offsets(&text, span.line, span.end_line).ok_or_else(|| {
            WriterError::SpanMismatch {
                path: span.file.clone(),
                line: span.line,
                reason: format!(
                    "lines {}..={} do not exist in file",
                    span.line, span.end_line
                ),
            }
        })?;

    let slice = &text[start..end];
    if !span.raw_text.is_empty() && slice != span.raw_text {
        return Err(WriterError::SpanMismatch {
            path: span.file.clone(),
            line: span.line,
            reason: "file content at span no longer matches captured raw_text".to_owned(),
        });
    }

    Ok((text, sha256, start, end))
}

/// Maps 1-based inclusive `(start_line, end_line)` to exact byte offsets `[start, end)`.
fn line_range_byte_offsets(
    text: &str,
    start_line: usize,
    end_line: usize,
) -> Option<(usize, usize)> {
    let mut line_num = 1usize;
    let mut offset = 0usize;
    let mut start_byte = None;

    while offset < text.len() {
        let line_len = text[offset..]
            .find('\n')
            .map_or(text.len() - offset, |i| i + 1);
        if line_num == start_line {
            start_byte = Some(offset);
        }
        if line_num == end_line {
            return start_byte.map(|s| (s, offset + line_len));
        }
        offset += line_len;
        line_num += 1;
    }

    None
}

fn find_header_flag_range(header: &str, allow_bom: bool) -> Option<(usize, usize)> {
    let bytes = header.as_bytes();
    let mut pos = 0usize;
    if allow_bom && header.starts_with('\u{feff}') {
        pos = '\u{feff}'.len_utf8();
    }
    // Skip YYYY-MM-DD
    if bytes.len() < pos + 10 {
        return None;
    }
    let date_slice = &bytes[pos..pos + 10];
    if date_slice[4] != b'-' || date_slice[7] != b'-' {
        return None;
    }
    pos += 10;
    // Skip whitespace
    let ws_start = pos;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if pos == ws_start || pos >= bytes.len() {
        return None;
    }
    // Read bare token for flag or "txn"
    let tok_start = pos;
    while pos < bytes.len() && !matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n' | b';' | b'"') {
        pos += 1;
    }
    let token = &header[tok_start..pos];
    if token == "txn"
        || (token.chars().count() == 1 && token.chars().next().is_some_and(is_valid_flag))
    {
        Some((tok_start, pos))
    } else {
        None
    }
}

fn find_header_quoted_ranges(header: &str, allow_bom: bool) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let bytes = header.as_bytes();
    let mut i = if allow_bom && header.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut in_quote = false;
    let mut quote_start = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_quote => {
                i += 2;
                continue;
            }
            b'"' => {
                if in_quote {
                    ranges.push((quote_start, i + 1));
                    in_quote = false;
                } else {
                    quote_start = i;
                    in_quote = true;
                }
            }
            b';' if !in_quote => break,
            _ => {}
        }
        i += 1;
    }
    ranges
}

fn find_posting_account_ranges(block: &str, header_len: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut offset = header_len;
    while offset < block.len() {
        let rest = &block[offset..];
        let (line_len, _) = logical_line_span(rest);
        let raw = &rest[..line_len];
        let trimmed = raw.trim_start_matches([' ', '\t']);
        if !trimmed.is_empty()
            && !trimmed.starts_with(';')
            && !trimmed.starts_with('\r')
            && !trimmed.starts_with('\n')
            && !is_metadata_line(trimmed)
        {
            // Posting line: skip indentation, optional flag + whitespace, then read account token.
            let indent_len = raw.len() - trimmed.len();
            let mut cursor = offset + indent_len;
            let line_bytes = block.as_bytes();
            let line_end = offset + line_len;

            // Check optional single-char posting flag followed by space/tab.
            let first_tok_start = cursor;
            while cursor < line_end
                && !matches!(line_bytes[cursor], b' ' | b'\t' | b'\r' | b'\n' | b';')
            {
                cursor += 1;
            }
            let first_tok = &block[first_tok_start..cursor];
            let (acct_start, acct_end) = if first_tok.chars().count() == 1
                && first_tok.chars().next().is_some_and(is_valid_flag)
            {
                while cursor < line_end && matches!(line_bytes[cursor], b' ' | b'\t') {
                    cursor += 1;
                }
                let start = cursor;
                while cursor < line_end
                    && !matches!(line_bytes[cursor], b' ' | b'\t' | b'\r' | b'\n' | b';')
                {
                    cursor += 1;
                }
                (start, cursor)
            } else {
                (first_tok_start, cursor)
            };

            if acct_end > acct_start {
                ranges.push((acct_start, acct_end));
            }
        }
        offset += line_len;
    }
    ranges
}

fn logical_line_span(text: &str) -> (usize, usize) {
    let first_len = text.find('\n').map_or(text.len(), |i| i + 1);
    let mut length = first_len;
    let mut lines = 1usize;
    let mut quoted = quote_state(&text[..first_len], false);
    while quoted && length < text.len() {
        let rest = &text[length..];
        let phys_len = rest.find('\n').map_or(rest.len(), |i| i + 1);
        quoted = quote_state(&rest[..phys_len], quoted);
        length += phys_len;
        lines += 1;
    }
    (length, lines)
}

fn quote_state(text: &str, mut quoted: bool) -> bool {
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b';' if !quoted => break,
            _ => {}
        }
    }
    quoted
}

fn is_metadata_line(trimmed: &str) -> bool {
    trimmed
        .split_once(':')
        .is_some_and(|(key, _)| is_valid_metadata_key(key))
}

fn is_valid_metadata_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn is_valid_flag(flag: char) -> bool {
    matches!(
        flag,
        '*' | '!' | '&' | '?' | '%' | 'P' | 'S' | 'T' | 'C' | 'U' | 'R' | 'M' | '#'
    )
}

fn is_valid_marker(marker: &str) -> bool {
    !marker.is_empty()
        && marker
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'))
}

pub(crate) fn is_valid_account(name: &str) -> bool {
    AccountType::from_account(name).is_some()
        && name.contains(':')
        && name.split(':').all(|component| {
            let mut chars = component.chars();
            chars
                .next()
                .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
                && chars.all(|c| c.is_alphanumeric() || c == '-')
        })
}

fn escape_beancount_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn detect_line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn file_label(path: &Path) -> Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

/// Generates a standard unified diff with 3 lines of context.
fn build_unified_diff(path: &Path, old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    // Trim common prefix and suffix for clean, fast diffing on large ledgers.
    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];

    let context = 3usize;
    let ctx_before_start = prefix.saturating_sub(context);
    let ctx_after_end_old = (old_lines.len() - suffix + context).min(old_lines.len());
    let ctx_after_end_new = (new_lines.len() - suffix + context).min(new_lines.len());

    let old_count = ctx_after_end_old - ctx_before_start;
    let new_count = ctx_after_end_new - ctx_before_start;
    let old_start = if old_count == 0 {
        0
    } else {
        ctx_before_start + 1
    };
    let new_start = if new_count == 0 {
        0
    } else {
        ctx_before_start + 1
    };

    let display_path = file_label(path);
    let mut diff = String::new();
    let _ = writeln!(diff, "--- a/{display_path}");
    let _ = writeln!(diff, "+++ b/{display_path}");
    let _ = writeln!(
        diff,
        "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
    );

    for line in &old_lines[ctx_before_start..prefix] {
        let _ = writeln!(diff, " {line}");
    }
    for line in old_mid {
        let _ = writeln!(diff, "-{line}");
    }
    for line in new_mid {
        let _ = writeln!(diff, "+{line}");
    }
    for line in &old_lines[old_lines.len() - suffix..ctx_after_end_old] {
        let _ = writeln!(diff, " {line}");
    }

    diff
}
