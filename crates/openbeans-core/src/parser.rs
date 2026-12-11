use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::NaiveDate;
use sha2::{Digest, Sha256};

use crate::decimal::Decimal;
use crate::model::{
    AccountType, Amount, Balance, Close, Commodity, CostSpec, Custom, Diagnostic, Document, Entry,
    Event, IncludePattern, Ledger, LedgerOption, Note, Open, Pad, Plugin, Posting, Price,
    PriceSpec, Query, SourceFile, SourceSpan, Transaction,
};

mod number;

use number::{number, starts_with_number};

/// Parse a ledger and its includes. File and syntax errors are reported in the ledger.
pub fn parse(path: impl AsRef<Path>) -> Ledger {
    Parser::new().run(path.as_ref(), None)
}

/// Parse a supplied root file, resolving includes on disk relative to its path.
pub fn parse_text(path: impl AsRef<Path>, text: &str) -> Ledger {
    Parser::new().run(path.as_ref(), Some(text))
}

/// Resolve a recorded include pattern in the same order used by the parser.
pub fn include_matches(pattern: &str) -> Result<Vec<PathBuf>, String> {
    let mut first_error = None;
    let paths = collect_include_matches(pattern, |error| {
        first_error.get_or_insert(error);
    })
    .map_err(|error| error.to_string())?;
    match first_error {
        Some(error) => Err(error.to_string()),
        None => Ok(paths),
    }
}

fn collect_include_matches(
    pattern: &str,
    mut on_error: impl FnMut(glob::GlobError),
) -> Result<Vec<PathBuf>, glob::PatternError> {
    let options = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: true,
    };
    let mut paths = Vec::new();
    for result in glob::glob_with(pattern, options)? {
        match result {
            Ok(path) if path.is_file() => paths.push(path),
            Ok(_) => {}
            Err(error) => on_error(error),
        }
    }
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}

struct Parser {
    ledger: Ledger,
    active: HashSet<PathBuf>,
    seen: HashMap<PathBuf, usize>,
    manifested: HashSet<PathBuf>,
}

struct File<'a> {
    path: PathBuf,
    identity: PathBuf,
    text: Cow<'a, str>,
    offset: usize,
    line: usize,
    scope: Scope,
}

struct PendingInclude {
    pattern: usize,
    next: usize,
    origin: SourceSpan,
}

enum Work<'a> {
    File(File<'a>),
    Include(PendingInclude),
}

#[derive(Default)]
struct Scope {
    tags: Vec<(String, SourceSpan)>,
    metadata: Vec<(String, String, SourceSpan)>,
}

impl Scope {
    fn apply_metadata(&self, local: Vec<(String, String)>) -> Vec<(String, String)> {
        if self.metadata.is_empty() {
            return local;
        }
        let mut result = Vec::with_capacity(self.metadata.len() + local.len());
        for (key, value, _) in &self.metadata {
            set_metadata(&mut result, key, value.clone());
        }
        for (key, value) in local {
            if let Some((_, old)) = result.iter_mut().find(|(existing, _)| *existing == key) {
                *old = value;
            } else {
                result.push((key, value));
            }
        }
        result
    }

    fn apply_tags(&self, tags: &mut Vec<String>) {
        if self.tags.is_empty() {
            return;
        }
        let mut result = Vec::with_capacity(self.tags.len() + tags.len());
        for (tag, _) in &self.tags {
            if !result.contains(tag) {
                result.push(tag.clone());
            }
        }
        for tag in tags.drain(..) {
            if !result.contains(&tag) {
                result.push(tag);
            }
        }
        *tags = result;
    }
}

impl Parser {
    fn new() -> Self {
        Self {
            ledger: Ledger::default(),
            active: HashSet::new(),
            seen: HashMap::new(),
            manifested: HashSet::new(),
        }
    }

    fn run(mut self, path: &Path, text: Option<&str>) -> Ledger {
        let start = Instant::now();
        let mut work = Vec::new();
        if let Some(file) = self.open(path.to_path_buf(), text, None) {
            work.push(Work::File(file));
        }
        while let Some(item) = work.last_mut() {
            match item {
                Work::File(file) => {
                    if let Some(block) = Block::next(&file.text, &mut file.offset, &mut file.line) {
                        if let Some(include) = self.block(&file.path, &mut file.scope, block) {
                            work.push(Work::Include(include));
                        }
                    } else {
                        self.active.remove(&file.identity);
                        for (tag, span) in &file.scope.tags {
                            self.warn(format!("tag #{tag} was pushed but not popped"), span);
                        }
                        for (key, _, span) in &file.scope.metadata {
                            self.warn(
                                format!("metadata key {key}: was pushed but not popped"),
                                span,
                            );
                        }
                        work.pop();
                    }
                }
                Work::Include(include) => {
                    let paths = &self.ledger.include_patterns[include.pattern].paths;
                    if let Some(path) = paths.get(include.next).cloned() {
                        include.next += 1;
                        if let Some(file) = self.open(path, None, Some(&include.origin)) {
                            work.push(Work::File(file));
                        }
                    } else {
                        work.pop();
                    }
                }
            }
        }
        self.ledger.metrics.parse_us = start.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
        self.ledger
    }

    fn open<'a>(
        &mut self,
        path: PathBuf,
        supplied: Option<&'a str>,
        origin: Option<&SourceSpan>,
    ) -> Option<File<'a>> {
        let absolute = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
        let identity = fs::canonicalize(&absolute).unwrap_or_else(|_| absolute.clone());
        if self.active.contains(&identity) {
            self.file_error(
                &path,
                origin,
                format!("include cycle through {}", path.display()),
            );
            return None;
        }
        if !self.manifested.insert(absolute.clone()) {
            return None;
        }
        if let Some(&index) = self.seen.get(&identity) {
            let previous = &self.ledger.manifest[index];
            self.ledger.manifest.push(SourceFile {
                path: absolute,
                ..*previous
            });
            return None;
        }
        let (text, sha256, modified, len) = if let Some(text) = supplied {
            (
                Cow::Borrowed(text),
                Sha256::digest(text.as_bytes()).into(),
                None,
                text.len() as u64,
            )
        } else {
            let read = || {
                let metadata = fs::metadata(&absolute)?;
                if !metadata.is_file() {
                    return Err(std::io::Error::other("not a regular file"));
                }
                let bytes = fs::read(&absolute)?;
                Ok((metadata, bytes))
            };
            let (metadata, bytes) = match read() {
                Ok(result) => result,
                Err(error) => {
                    self.file_error(
                        &path,
                        origin,
                        format!("cannot read {}: {error}", path.display()),
                    );
                    return None;
                }
            };
            let sha256 = Sha256::digest(&bytes).into();
            let len = bytes.len() as u64;
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(error) => {
                    let offset = error.utf8_error().valid_up_to();
                    let bytes = error.into_bytes();
                    let (line, start) = bytes[..offset]
                        .iter()
                        .enumerate()
                        .filter(|&(_, byte)| *byte == b'\n')
                        .fold((1, 0), |(line, _), (index, _)| (line + 1, index + 1));
                    let end = bytes[offset..]
                        .iter()
                        .position(|byte| *byte == b'\n')
                        .map_or(bytes.len(), |index| offset + index + 1);
                    self.error(
                        "source is not valid UTF-8; undecodable bytes were replaced",
                        &span(
                            &path,
                            line,
                            line,
                            &String::from_utf8_lossy(&bytes[start..end]),
                        ),
                    );
                    String::from_utf8_lossy(&bytes).into_owned()
                }
            };
            (Cow::Owned(text), sha256, metadata.modified().ok(), len)
        };
        self.seen
            .insert(identity.clone(), self.ledger.manifest.len());
        self.ledger.manifest.push(SourceFile {
            path: absolute,
            sha256,
            modified,
            len,
            lines: text.lines().count(),
        });
        self.active.insert(identity.clone());
        Some(File {
            path,
            identity,
            text,
            offset: 0,
            line: 1,
            scope: Scope::default(),
        })
    }

    fn file_error(&mut self, path: &Path, origin: Option<&SourceSpan>, message: String) {
        if let Some(origin) = origin {
            self.error(message, origin);
        } else {
            self.error(message, &span(path, 1, 1, ""));
        }
    }

    fn error(&mut self, message: impl Into<String>, span: &SourceSpan) {
        self.ledger
            .diagnostics
            .push(Diagnostic::error(message, span));
    }

    fn warn(&mut self, message: impl Into<String>, span: &SourceSpan) {
        self.ledger
            .diagnostics
            .push(Diagnostic::warning(message, span));
    }

    fn block(
        &mut self,
        path: &Path,
        scope: &mut Scope,
        block: Block<'_>,
    ) -> Option<PendingInclude> {
        let header = without_bom(block.header, block.line);
        if indentation(header) != 0 {
            self.error(
                "unexpected indented line outside a directive",
                &block.span(path),
            );
            return None;
        }
        let mut tokens = Tokens::new(header);
        let outcome = (|| {
            let directive = tokens.bare("a directive")?;
            if looks_dated(directive) {
                let date = date(directive)?;
                let kind = tokens.bare("a dated directive or transaction flag")?;
                let directive = Dated::parse(kind, &mut tokens)?;
                self.dated(path, scope, &block, date, directive)?;
                return Ok(None);
            }
            match directive {
                "include" => {
                    let pattern = tokens.quoted("an include path")?;
                    tokens.finish()?;
                    return Ok(self.include(path, &pattern, block.span(path)));
                }
                "option" => {
                    let key = tokens.quoted("an option key")?;
                    let value = tokens.quoted("an option value")?;
                    tokens.finish()?;
                    let span = block.span(path);
                    let root = match key.as_str() {
                        "name_assets" => Some(AccountType::Assets),
                        "name_liabilities" => Some(AccountType::Liabilities),
                        "name_equity" => Some(AccountType::Equity),
                        "name_income" => Some(AccountType::Income),
                        "name_expenses" => Some(AccountType::Expenses),
                        _ => None,
                    };
                    if let Some(root) = root
                        && value != root.as_str()
                    {
                        self.error(
                            format!(
                                "Option {key:?} sets an unsupported account root {value:?}. \
                                 Use the canonical root {:?} or open this ledger in Beancount; \
                                 OpenBeans reports may be incomplete.",
                                root.as_str()
                            ),
                            &span,
                        );
                    }
                    self.ledger.options.push(LedgerOption { key, value, span });
                }
                "plugin" => {
                    let name = tokens.quoted("a plugin name")?;
                    let config = if tokens.peek()?.is_some() {
                        Some(tokens.quoted("a plugin configuration string")?)
                    } else {
                        None
                    };
                    tokens.finish()?;
                    let span = block.span(path);
                    self.warn(
                        format!(
                            "Declared plugin {name:?} was not executed. OpenBeans does not run \
                             ledger-provided plugins; reports may be incomplete."
                        ),
                        &span,
                    );
                    self.ledger.plugins.push(Plugin { name, config, span });
                }
                "pushtag" | "poptag" => {
                    let tag = tokens.bare("a #tag")?;
                    let tag = marker(tag, '#').ok_or_else(|| format!("invalid tag {tag:?}"))?;
                    tokens.finish()?;
                    if directive == "pushtag" {
                        scope.tags.push((tag.to_owned(), block.span(path)));
                    } else if let Some(index) =
                        scope.tags.iter().rposition(|(active, _)| active == tag)
                    {
                        scope.tags.remove(index);
                    } else {
                        self.warn(format!("tag #{tag} is not pushed"), &block.span(path));
                    }
                }
                "pushmeta" => {
                    let (key, rest) = metadata_key(tokens.rest)
                        .ok_or_else(|| "expected a metadata key followed by ':'".to_owned())?;
                    let value = metadata_value(rest)?;
                    scope
                        .metadata
                        .push((key.to_owned(), value, block.span(path)));
                }
                "popmeta" => {
                    let key = tokens.bare("a metadata key")?;
                    let key = key.strip_suffix(':').unwrap_or(key);
                    tokens.finish()?;
                    if !valid_key(key) {
                        return Err(format!("invalid metadata key {key:?}"));
                    }
                    if let Some(index) = scope
                        .metadata
                        .iter()
                        .rposition(|(active, _, _)| active == key)
                    {
                        scope.metadata.remove(index);
                    } else {
                        self.warn(
                            format!("metadata key {key}: is not pushed"),
                            &block.span(path),
                        );
                    }
                }
                _ => return Err(format!("unknown directive {directive:?}")),
            }
            Ok(None)
        })();
        match outcome {
            Ok(include) => include,
            Err(message) => {
                self.error(message, &block.span(path));
                None
            }
        }
    }

    fn include(
        &mut self,
        path: &Path,
        requested: &str,
        origin: SourceSpan,
    ) -> Option<PendingInclude> {
        let target = Path::new(requested);
        let pattern = if target.is_absolute() {
            requested.to_owned()
        } else {
            let parent = path
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let parent = match std::path::absolute(parent) {
                Ok(parent) => parent,
                Err(error) => {
                    self.error(
                        format!("cannot resolve include directory: {error}"),
                        &origin,
                    );
                    return None;
                }
            };
            let Some(parent) = parent.to_str() else {
                self.error("include directory is not valid UTF-8", &origin);
                return None;
            };
            let escaped = glob::Pattern::escape(parent);
            let separator = if escaped.ends_with(std::path::MAIN_SEPARATOR) {
                ""
            } else {
                std::path::MAIN_SEPARATOR_STR
            };
            format!("{escaped}{separator}{requested}")
        };
        let paths = match collect_include_matches(&pattern, |error| {
            self.error(
                format!("cannot traverse include {requested:?}: {error}"),
                &origin,
            );
        }) {
            Ok(paths) => paths,
            Err(error) => {
                self.error(
                    format!("cannot resolve include {requested:?}: {error}"),
                    &origin,
                );
                return None;
            }
        };
        let matches = !paths.is_empty();
        if !matches {
            self.error(format!("include {requested:?} matched no files"), &origin);
        }
        let index = self.ledger.include_patterns.len();
        self.ledger
            .include_patterns
            .push(IncludePattern { pattern, paths });
        matches.then_some(PendingInclude {
            pattern: index,
            next: 0,
            origin,
        })
    }

    fn dated(
        &mut self,
        path: &Path,
        scope: &Scope,
        block: &Block<'_>,
        date: NaiveDate,
        mut directive: Dated,
    ) -> Result<(), String> {
        let mut local = Vec::new();
        let mut postings: Vec<Posting> = Vec::new();
        let mut previous_posting_indent = None;
        let mut transaction_labels = match &mut directive {
            Dated::Transaction { tags, links, .. } => Some((tags, links)),
            _ => None,
        };
        let mut body = &block.raw[block.header.len()..];
        let mut line = block.line + block.header_lines;
        while !body.is_empty() {
            let (raw, count, kind) = body_line(body);
            body = &body[raw.len()..];
            let current_line = line;
            line += count;
            let result = match (kind, transaction_labels.as_mut()) {
                (BodyLine::Ignored, _) => continue,
                (BodyLine::Metadata(key, rest), _) => metadata_value(rest).map(|value| {
                    if let Some(posting) = postings.last_mut()
                        && previous_posting_indent.is_some_and(|columns| indentation(raw) > columns)
                    {
                        set_metadata(&mut posting.metadata, key, value);
                    } else {
                        set_metadata(&mut local, key, value);
                        previous_posting_indent = None;
                    }
                }),
                (BodyLine::Labels, Some((tags, links))) => {
                    previous_posting_indent = None;
                    append_labels(&mut Tokens::new(raw), tags, links)
                }
                (BodyLine::Posting, Some(_)) => posting(raw).map(|posting| {
                    previous_posting_indent = Some(indentation(raw));
                    postings.push(posting);
                }),
                _ => Err("expected indented directive metadata".to_owned()),
            };
            if let Err(message) = result {
                if transaction_labels.is_some() {
                    return Err(format!(
                        "Transaction rejected (line {current_line}): {message}"
                    ));
                }
                self.error(message, &span(path, current_line, line - 1, raw));
            }
        }
        let metadata = scope.apply_metadata(local);
        let span = block.span(path);
        let entry_order = self.ledger.entries.len() as i64;
        macro_rules! entry {
            ($name:ident { $($fields:tt)* }) => {
                Entry::$name($name { date, metadata, span, entry_order, $($fields)* })
            };
        }
        let entry = match directive {
            Dated::Transaction {
                flag,
                payee,
                narration,
                mut tags,
                links,
            } => {
                scope.apply_tags(&mut tags);
                entry!(Transaction {
                    flag,
                    payee,
                    narration,
                    tags,
                    links,
                    postings
                })
            }
            Dated::Open {
                account,
                currencies,
                booking,
            } => entry!(Open {
                account,
                currencies,
                booking
            }),
            Dated::Close(account) => entry!(Close { account }),
            Dated::Balance {
                account,
                amount,
                amount_precision,
                tolerance,
            } => {
                entry!(Balance {
                    account,
                    amount,
                    amount_precision: Some(amount_precision),
                    tolerance,
                    status: None
                })
            }
            Dated::Pad {
                account,
                source_account,
            } => entry!(Pad {
                account,
                source_account
            }),
            Dated::Price { commodity, amount } => entry!(Price { commodity, amount }),
            Dated::Note {
                account,
                comment,
                mut tags,
                links,
            } => {
                scope.apply_tags(&mut tags);
                entry!(Note {
                    account,
                    comment,
                    tags,
                    links
                })
            }
            Dated::Document {
                account,
                filename,
                mut tags,
                links,
            } => {
                scope.apply_tags(&mut tags);
                entry!(Document {
                    account,
                    filename,
                    tags,
                    links
                })
            }
            Dated::Event {
                event_type,
                description,
            } => entry!(Event {
                event_type,
                description
            }),
            Dated::Query { name, query_string } => entry!(Query { name, query_string }),
            Dated::Custom {
                custom_type,
                values,
            } => entry!(Custom {
                custom_type,
                values
            }),
            Dated::Commodity(commodity) => entry!(Commodity { commodity }),
        };
        self.ledger.counts.record(entry.kind());
        self.ledger.entries.push(entry);
        Ok(())
    }
}

fn span(path: &Path, line: usize, end_line: usize, raw: &str) -> SourceSpan {
    SourceSpan {
        file: path.to_path_buf(),
        line,
        end_line,
        raw_text: raw.to_owned(),
    }
}

struct Block<'a> {
    raw: &'a str,
    header: &'a str,
    line: usize,
    header_lines: usize,
    end_line: usize,
}

impl<'a> Block<'a> {
    fn next(text: &'a str, offset: &mut usize, line: &mut usize) -> Option<Self> {
        while *offset < text.len() {
            let rest = &text[*offset..];
            let physical = physical_line(rest);
            let header = without_bom(physical, *line);
            if ignored(header) {
                *offset += physical.len();
                *line += 1;
                continue;
            }
            let first_line = *line;
            let (header, header_lines) = logical_line(rest);
            let mut length = header.len();
            let mut lines = header_lines;
            if looks_dated(without_bom(header, first_line)) {
                let mut scan = length;
                let mut scanned_lines = lines;
                while scan < rest.len() {
                    let current = &rest[scan..];
                    let physical = physical_line(current);
                    let indented = indentation(physical) != 0;
                    let ignored = ignored(physical);
                    if !indented && !ignored {
                        break;
                    }
                    let (raw, count) = if ignored {
                        (physical, 1)
                    } else {
                        logical_line(current)
                    };
                    scan += raw.len();
                    scanned_lines += count;
                    // Blank and outdented comment lines belong to the block only if followed by a body line.
                    if indented && !physical.trim().is_empty() {
                        length = scan;
                        lines = scanned_lines;
                    }
                }
            }
            *offset += length;
            *line += lines;
            return Some(Self {
                raw: &rest[..length],
                header,
                line: first_line,
                header_lines,
                end_line: *line - 1,
            });
        }
        None
    }

    fn span(&self, path: &Path) -> SourceSpan {
        span(path, self.line, self.end_line, self.raw)
    }
}

fn physical_line(text: &str) -> &str {
    text.find('\n').map_or(text, |end| &text[..=end])
}

pub(crate) fn logical_line(text: &str) -> (&str, usize) {
    let physical = physical_line(text);
    let mut length = physical.len();
    let mut lines = 1;
    let mut quoted = quote_state(physical, false);
    while quoted && length < text.len() {
        let physical = physical_line(&text[length..]);
        if starts_header(physical) {
            break;
        }
        quoted = quote_state(physical, quoted);
        length += physical.len();
        lines += 1;
    }
    (&text[..length], lines)
}

pub(crate) enum BodyLine<'a> {
    Ignored,
    Metadata(&'a str, &'a str),
    Labels,
    Posting,
}

pub(crate) fn body_line(input: &str) -> (&str, usize, BodyLine<'_>) {
    let physical = physical_line(input);
    if ignored(physical) {
        return (physical, 1, BodyLine::Ignored);
    }
    let (raw, count) = logical_line(input);
    let text = raw.trim_start();
    let kind = if let Some((key, rest)) = metadata_key(text) {
        BodyLine::Metadata(key, rest)
    } else if text.starts_with('^')
        || text
            .strip_prefix('#')
            .is_some_and(|suffix| !suffix.is_empty() && !suffix.starts_with(char::is_whitespace))
    {
        BodyLine::Labels
    } else {
        BodyLine::Posting
    };
    (raw, count, kind)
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

fn starts_header(physical: &str) -> bool {
    if indentation(physical) != 0 {
        return false;
    }
    let first = physical.split_ascii_whitespace().next().unwrap_or_default();
    looks_dated(first)
        || matches!(
            first,
            "include" | "option" | "plugin" | "pushtag" | "poptag" | "pushmeta" | "popmeta"
        )
}

fn without_bom(text: &str, line: usize) -> &str {
    if line == 1 {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    } else {
        text
    }
}

fn ignored(text: &str) -> bool {
    if text.starts_with(['#', '*']) {
        return true;
    }
    let text = text.trim_start();
    text.is_empty() || text.starts_with(';')
}

fn indentation(text: &str) -> usize {
    let mut columns = 0;
    for byte in text.bytes() {
        match byte {
            b' ' => columns += 1,
            b'\t' => columns += 8 - columns % 8,
            _ => break,
        }
    }
    columns
}

fn looks_dated(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.get(4) == Some(&b'-') && bytes[..4].iter().all(u8::is_ascii_digit)
}

fn is_date_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && looks_dated(text)
        && bytes[7] == b'-'
        && bytes[5..7]
            .iter()
            .chain(&bytes[8..])
            .all(u8::is_ascii_digit)
}

fn date(text: &str) -> Result<NaiveDate, String> {
    if text.len() == 10 && text.as_bytes()[7] == b'-' {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| format!("invalid date {text:?}"))
    } else {
        Err(format!("expected a YYYY-MM-DD date, got {text:?}"))
    }
}

#[derive(Clone, Copy, Debug)]
enum Token<'a> {
    Bare(&'a str),
    Quoted(&'a str),
}

#[derive(Clone, Copy)]
struct Tokens<'a> {
    rest: &'a str,
}

impl<'a> Tokens<'a> {
    fn new(rest: &'a str) -> Self {
        Self { rest }
    }

    fn next(&mut self) -> Result<Option<Token<'a>>, String> {
        let input = self.rest.trim_start();
        let bytes = input.as_bytes();
        let Some(&first) = bytes.first() else {
            return Ok(None);
        };
        if first == b';' {
            return Ok(None);
        }
        let (token, end) = match first {
            b'"' => {
                let mut cursor = 1;
                loop {
                    match bytes.get(cursor) {
                        Some(b'\\') => cursor += 2,
                        Some(b'"') => break (Token::Quoted(&input[1..cursor]), cursor + 1),
                        Some(_) => cursor += 1,
                        None => return Err("unterminated quoted string".to_owned()),
                    }
                }
            }
            b'{' | b'}' | b'@' => {
                let end = if bytes.get(1) == Some(&first) { 2 } else { 1 };
                (Token::Bare(&input[..end]), end)
            }
            b',' | b'~' => (Token::Bare(&input[..1]), 1),
            _ => {
                let number = first.is_ascii_digit()
                    || (matches!(first, b'.' | b'+' | b'-')
                        && bytes
                            .get(1)
                            .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'.'));
                let mut end = 1;
                while let Some(&byte) = bytes.get(end) {
                    if byte.is_ascii_whitespace()
                        || matches!(byte, b';' | b'"' | b'{' | b'}' | b'@' | b'~' | b'#' | b'^')
                    {
                        break;
                    }
                    if byte == b','
                        && !(number
                            && bytes[end - 1].is_ascii_digit()
                            && bytes.get(end + 1).is_some_and(u8::is_ascii_digit))
                    {
                        break;
                    }
                    end += 1;
                }
                (Token::Bare(&input[..end]), end)
            }
        };
        self.rest = &input[end..];
        Ok(Some(token))
    }

    fn peek(self) -> Result<Option<Token<'a>>, String> {
        let mut copy = self;
        copy.next()
    }

    fn consume(&mut self, token: &str) -> Result<bool, String> {
        if matches!(self.peek()?, Some(Token::Bare(bare)) if bare == token) {
            self.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn consume_cost_hash(&mut self) -> bool {
        if let Some(rest) = self.rest.trim_start().strip_prefix('#') {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn bare(&mut self, expected: &str) -> Result<&'a str, String> {
        match self.next()? {
            Some(Token::Bare(token)) => Ok(token),
            _ => Err(format!("expected {expected}")),
        }
    }

    fn quoted(&mut self, expected: &str) -> Result<String, String> {
        match self.next()? {
            Some(Token::Quoted(raw)) => Ok(unquote(raw)),
            _ => Err(format!("expected {expected}")),
        }
    }

    fn finish(self) -> Result<(), String> {
        match self.peek()? {
            None => Ok(()),
            Some(Token::Bare(token) | Token::Quoted(token)) => {
                Err(format!("unexpected token {token:?}"))
            }
        }
    }
}

fn unquote(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let mut result = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            match chars.next() {
                Some('"') => result.push('"'),
                Some('\\') => result.push('\\'),
                Some('n') => result.push('\n'),
                Some('r') => result.push('\r'),
                Some('t') => result.push('\t'),
                Some(other) => {
                    result.push('\\');
                    result.push(other);
                }
                None => result.push('\\'),
            }
        } else {
            result.push(character);
        }
    }
    result
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn metadata_key(raw: &str) -> Option<(&str, &str)> {
    raw.trim_start()
        .split_once(':')
        .filter(|(key, _)| valid_key(key))
}

fn metadata_value(raw: &str) -> Result<String, String> {
    let mut tokens = Tokens::new(raw);
    let value = match tokens.next()? {
        None => return Ok(String::new()),
        Some(Token::Quoted(value)) => {
            tokens.finish()?;
            return Ok(unquote(value));
        }
        Some(Token::Bare(value)) => value,
    };
    if is_date_token(value) {
        date(value)?;
    } else if !(valid_account(value)
        || valid_commodity(value)
        || marker(value, '#').is_some()
        || marker(value, '^').is_some())
    {
        if !starts_with_number(raw) {
            return Err(format!("invalid metadata value {value:?}"));
        }
        tokens = Tokens::new(raw);
        number(&mut tokens)?;
        if tokens.peek()?.is_some() {
            expression_commodity(&mut tokens)?;
        }
    }
    tokens.finish()?;
    Ok(raw[..raw.len() - tokens.rest.len()].trim().to_owned())
}

fn set_metadata(metadata: &mut Vec<(String, String)>, key: &str, value: String) {
    if let Some((_, old)) = metadata.iter_mut().find(|(existing, _)| existing == key) {
        *old = value;
    } else {
        metadata.push((key.to_owned(), value));
    }
}

fn marker(token: &str, prefix: char) -> Option<&str> {
    let marker = token.strip_prefix(prefix)?;
    (!marker.is_empty()
        && marker
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.')))
    .then_some(marker)
}

fn labels(tokens: &mut Tokens<'_>) -> Result<(Vec<String>, Vec<String>), String> {
    let mut tags = Vec::new();
    let mut links = Vec::new();
    append_labels(tokens, &mut tags, &mut links)?;
    Ok((tags, links))
}

fn append_labels(
    tokens: &mut Tokens<'_>,
    tags: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<(), String> {
    while let Some(token) = tokens.next()? {
        match token {
            Token::Bare(token) => {
                let (list, label) = if let Some(tag) = marker(token, '#') {
                    (&mut *tags, tag)
                } else if let Some(link) = marker(token, '^') {
                    (&mut *links, link)
                } else {
                    return Err(format!("expected a tag or link, got {token:?}"));
                };
                if !list.iter().any(|item| item == label) {
                    list.push(label.to_owned());
                }
            }
            Token::Quoted(_) => {
                return Err("unexpected quoted string after directive text".to_owned());
            }
        }
    }
    Ok(())
}

fn account(tokens: &mut Tokens<'_>) -> Result<String, String> {
    let name = tokens.bare("an account name")?;
    if valid_account(name) {
        Ok(name.to_owned())
    } else {
        Err(format!("invalid account name {name:?}"))
    }
}

fn valid_account(name: &str) -> bool {
    name.contains(':')
        && name.split(':').all(|component| {
            let mut chars = component.chars();
            chars
                .next()
                .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
                && chars.all(|c| c.is_alphanumeric() || c == '-')
        })
}

fn valid_commodity(token: &str) -> bool {
    let token = token.strip_prefix('/').unwrap_or(token);
    token.bytes().any(|byte| byte.is_ascii_uppercase())
        && token.bytes().all(|byte| {
            byte.is_ascii_uppercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'\'' | b'.' | b'_' | b'-')
        })
}

fn commodity(tokens: &mut Tokens<'_>) -> Result<String, String> {
    commodity_name(tokens).map(str::to_owned)
}

fn commodity_name<'a>(tokens: &mut Tokens<'a>) -> Result<&'a str, String> {
    let currency = tokens.bare("a commodity")?;
    if valid_commodity(currency) {
        Ok(currency)
    } else {
        Err(format!("invalid commodity {currency:?}"))
    }
}

fn expression_commodity<'a>(tokens: &mut Tokens<'a>) -> Result<&'a str, String> {
    let tail = tokens.rest.trim_start();
    if tail.starts_with(')') {
        return Err("unexpected ')' after arithmetic expression".to_owned());
    }
    if !tail.is_empty() && tail.len() == tokens.rest.len() && !tail.starts_with(';') {
        return Err("expected whitespace before the commodity".to_owned());
    }
    commodity_name(tokens)
}

fn decimal(token: &str) -> Result<Decimal, String> {
    Decimal::parse_rounded(token).map_err(|error| format!("invalid number {token:?}: {error}"))
}

fn precision(token: &str) -> u8 {
    token.split_once('.').map_or(0, |(_, digits)| {
        digits.len().min(usize::from(Decimal::MAX_SCALE)) as u8
    })
}

fn amount(tokens: &mut Tokens<'_>) -> Result<(Amount, u8), String> {
    let number = number(tokens)?;
    let amount = Amount {
        number: number.value,
        commodity: expression_commodity(tokens)?.to_owned(),
    };
    Ok((amount, number.precision))
}

fn flag(token: &str) -> Option<char> {
    let mut chars = token.chars();
    let flag = chars.next()?;
    (chars.next().is_none()
        && matches!(
            flag,
            '*' | '!' | '&' | '?' | '%' | 'P' | 'S' | 'T' | 'C' | 'U' | 'R' | 'M' | '#'
        ))
    .then_some(flag)
}

enum Dated {
    Transaction {
        flag: char,
        payee: Option<String>,
        narration: String,
        tags: Vec<String>,
        links: Vec<String>,
    },
    Open {
        account: String,
        currencies: Vec<String>,
        booking: Option<String>,
    },
    Close(String),
    Balance {
        account: String,
        amount: Amount,
        amount_precision: u8,
        tolerance: Option<Decimal>,
    },
    Pad {
        account: String,
        source_account: String,
    },
    Price {
        commodity: String,
        amount: Amount,
    },
    Note {
        account: String,
        comment: String,
        tags: Vec<String>,
        links: Vec<String>,
    },
    Document {
        account: String,
        filename: String,
        tags: Vec<String>,
        links: Vec<String>,
    },
    Event {
        event_type: String,
        description: String,
    },
    Query {
        name: String,
        query_string: String,
    },
    Custom {
        custom_type: String,
        values: Vec<String>,
    },
    Commodity(String),
}

impl Dated {
    fn parse(kind: &str, tokens: &mut Tokens<'_>) -> Result<Self, String> {
        let directive = match kind {
            "open" => {
                let account = account(tokens)?;
                let mut currencies = Vec::new();
                if matches!(tokens.peek()?, Some(Token::Bare(_))) {
                    loop {
                        currencies.push(commodity(tokens)?);
                        if !tokens.consume(",")? {
                            break;
                        }
                    }
                }
                let booking = if matches!(tokens.peek()?, Some(Token::Quoted(_))) {
                    Some(tokens.quoted("an account booking policy")?)
                } else {
                    None
                };
                Self::Open {
                    account,
                    currencies,
                    booking,
                }
            }
            "close" => Self::Close(account(tokens)?),
            "balance" => {
                let account = account(tokens)?;
                let raw = tokens.bare("a balance number")?;
                let number = decimal(raw)?;
                let tolerance = if tokens.consume("~")? {
                    let tolerance = decimal(tokens.bare("a tolerance number")?)?;
                    if tolerance < Decimal::ZERO {
                        return Err("balance tolerance cannot be negative".to_owned());
                    }
                    Some(tolerance)
                } else {
                    None
                };
                Self::Balance {
                    account,
                    amount: Amount {
                        number,
                        commodity: commodity(tokens)?,
                    },
                    amount_precision: precision(raw),
                    tolerance,
                }
            }
            "pad" => Self::Pad {
                account: account(tokens)?,
                source_account: account(tokens)?,
            },
            "price" => Self::Price {
                commodity: commodity(tokens)?,
                amount: amount(tokens)?.0,
            },
            "note" => {
                let account = account(tokens)?;
                let comment = tokens.quoted("note text")?;
                let (tags, links) = labels(tokens)?;
                Self::Note {
                    account,
                    comment,
                    tags,
                    links,
                }
            }
            "document" => {
                let account = account(tokens)?;
                let filename = tokens.quoted("a document path")?;
                let (tags, links) = labels(tokens)?;
                Self::Document {
                    account,
                    filename,
                    tags,
                    links,
                }
            }
            "event" => Self::Event {
                event_type: tokens.quoted("an event type")?,
                description: tokens.quoted("an event description")?,
            },
            "query" => Self::Query {
                name: tokens.quoted("a query name")?,
                query_string: tokens.quoted("a query string")?,
            },
            "custom" => Self::Custom {
                custom_type: tokens.quoted("a custom directive type")?,
                values: custom_values(tokens)?,
            },
            "commodity" => Self::Commodity(commodity(tokens)?),
            _ => {
                let flag = if kind == "txn" { Some('*') } else { flag(kind) }
                    .ok_or_else(|| format!("unknown dated directive {kind:?}"))?;
                let first = if matches!(tokens.peek()?, Some(Token::Quoted(_))) {
                    tokens.quoted("transaction text")?
                } else {
                    String::new()
                };
                let (payee, narration) = if matches!(tokens.peek()?, Some(Token::Quoted(_))) {
                    (Some(first), tokens.quoted("a narration")?)
                } else {
                    (None, first)
                };
                let (tags, links) = labels(tokens)?;
                Self::Transaction {
                    flag,
                    payee,
                    narration,
                    tags,
                    links,
                }
            }
        };
        tokens.finish()?;
        Ok(directive)
    }
}

fn custom_values(tokens: &mut Tokens<'_>) -> Result<Vec<String>, String> {
    let mut values = Vec::new();
    while let Some(value) = tokens.next()? {
        match value {
            Token::Quoted(value) => values.push(unquote(value)),
            Token::Bare(value) => {
                let next = tokens.peek()?;
                if let Some(Token::Bare(currency)) = next
                    && valid_commodity(currency)
                    && Decimal::parse_str(value).is_ok()
                {
                    tokens.next()?;
                    values.push(format!("{value} {currency}"));
                } else {
                    values.push(value.to_owned());
                }
            }
        }
    }
    Ok(values)
}

fn posting(raw: &str) -> Result<Posting, String> {
    let mut tokens = Tokens::new(raw);
    let flag = if let Some(Token::Bare(token)) = tokens.peek()? {
        flag(token)
    } else {
        None
    };
    if flag.is_some() {
        tokens.next()?;
    }
    let account = account(&mut tokens)?;
    let (units, units_precision) = match tokens.peek()? {
        None | Some(Token::Bare("{" | "{{" | "@" | "@@")) => (None, None),
        _ => {
            let (units, precision) = amount(&mut tokens)?;
            (Some(units), Some(precision))
        }
    };
    let cost = if tokens.consume("{{")? {
        Some(cost(&mut tokens, true)?)
    } else if tokens.consume("{")? {
        Some(cost(&mut tokens, false)?)
    } else {
        None
    };
    let price_marker = if tokens.consume("@@")? {
        Some("@@")
    } else if tokens.consume("@")? {
        Some("@")
    } else {
        None
    };
    let price = price_marker
        .map(|marker| posting_price(&mut tokens, marker))
        .transpose()?;
    tokens.finish()?;
    Ok(Posting {
        account,
        units,
        cost,
        price,
        flag,
        units_precision,
        ..Posting::default()
    })
}

fn posting_price(tokens: &mut Tokens<'_>, marker: &str) -> Result<PriceSpec, String> {
    let inferred = match tokens.peek()? {
        None => true,
        Some(Token::Bare(symbol)) => valid_commodity(symbol),
        Some(Token::Quoted(_)) => false,
    };
    if inferred {
        return Err(format!(
            "Inferred posting prices using {marker:?} are not supported; \
             specify a price number and commodity after {marker}"
        ));
    }
    Ok(PriceSpec {
        amount: amount(tokens)?.0,
        is_total: marker == "@@",
    })
}

fn cost_number(tokens: &mut Tokens<'_>) -> Result<Decimal, String> {
    if matches!(tokens.peek()?, Some(Token::Bare(symbol)) if valid_commodity(symbol)) {
        return Err(
            "Inferred posting costs such as {USD} are not supported; specify a cost number and commodity"
                .to_owned(),
        );
    }
    Ok(number(tokens)?.value)
}

fn cost_commodity(tokens: &mut Tokens<'_>) -> Result<String, String> {
    if matches!(tokens.peek()?, None | Some(Token::Bare("}" | "}}" | ","))) {
        return Err(
            "Inferred posting cost commodities are not supported; specify a commodity after the cost number"
                .to_owned(),
        );
    }
    expression_commodity(tokens).map(str::to_owned)
}

fn cost(tokens: &mut Tokens<'_>, is_total: bool) -> Result<CostSpec, String> {
    let mut cost = CostSpec::default();
    let closer = if is_total { "}}" } else { "}" };
    if tokens.consume(closer)? {
        return Ok(cost);
    }
    loop {
        match tokens.peek()? {
            Some(Token::Quoted(label)) if cost.label.is_none() => {
                tokens.next()?;
                cost.label = Some(unquote(label));
            }
            Some(Token::Bare(token)) if is_date_token(token) => {
                if cost.date.is_some() {
                    return Err("repeated posting cost date".to_owned());
                }
                tokens.next()?;
                cost.date = Some(date(token)?);
            }
            Some(Token::Bare(_)) if cost.unit_cost.is_none() && cost.total_cost.is_none() => {
                if is_total || tokens.consume_cost_hash() {
                    cost.total_cost = Some(Amount {
                        number: cost_number(tokens)?,
                        commodity: cost_commodity(tokens)?,
                    });
                } else {
                    let number = cost_number(tokens)?;
                    if tokens.consume_cost_hash() {
                        let total = cost_number(tokens)?;
                        let currency = cost_commodity(tokens)?;
                        cost.unit_cost = Some(Amount {
                            number,
                            commodity: currency.clone(),
                        });
                        cost.total_cost = Some(Amount {
                            number: total,
                            commodity: currency,
                        });
                    } else {
                        cost.unit_cost = Some(Amount {
                            number,
                            commodity: cost_commodity(tokens)?,
                        });
                    }
                }
            }
            None => return Err(format!("missing closing {closer:?} in posting cost")),
            Some(_) => return Err("unexpected or repeated posting cost component".to_owned()),
        }
        if tokens.consume(closer)? {
            return Ok(cost);
        }
        if !tokens.consume(",")? {
            return Err(format!("expected ',' or {closer:?} in posting cost"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EntryKind, Severity};

    #[test]
    fn ignores_top_level_markdown_and_org_headings_in_ledger_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("headings.beancount");
        fs::write(
            &path,
            concat!(
                "\u{feff}# Heading with a \" quote\n",
                "2025-01-01 open Assets:US:Checking USD\n",
                "## Subheading\n",
                "* Org Heading\n",
                "; Comment\n",
                "2025-01-02 close Assets:US:Checking\n",
                "#trailing-heading\n",
            ),
        )
        .unwrap();
        let ledger = parse(path);
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        assert_eq!(
            ledger.entries.iter().map(Entry::kind).collect::<Vec<_>>(),
            [EntryKind::Open, EntryKind::Close]
        );
        assert_eq!(ledger.entries[1].span().line, 6);
    }

    #[test]
    fn transaction_body_labels_keep_order_and_skip_inline_comments() {
        let ledger = parse_text(
            "labels.beancount",
            concat!(
                "2024-03-15 * \"Acme Corp\" \"Acquisition payout\" #header ^receipt\n",
                "   ^buyout\n",
                "   #equity #tax-event ^confirmation ; #ignored ^ignored\n",
                "   # Assets:US:Checking 1000.00 USD\n",
                "# In-block comment with a \" quote\n",
                "   #header #equity ^buyout ^receipt\n",
                "   Income:US:CapitalGains\n",
            ),
        );
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let transaction = ledger.transactions().next().unwrap();
        assert_eq!(transaction.tags, ["header", "equity", "tax-event"]);
        assert_eq!(transaction.links, ["receipt", "buyout", "confirmation"]);
        assert_eq!(transaction.postings[0].account, "Assets:US:Checking");
        assert_eq!(transaction.postings[0].flag, Some('#'));
        assert_eq!(transaction.postings[1].account, "Income:US:CapitalGains");
    }

    #[test]
    fn rejects_invalid_labels_and_non_label_tokens_on_continuation_lines() {
        for invalid in [
            "^",
            "#bad:tag",
            "^buyout Assets:US:Checking",
            "#tag \"text\"",
        ] {
            let ledger = parse_text(
                "invalid-labels.beancount",
                &format!(
                    "2024-03-15 * \"Invalid labels\"\n   {invalid}\n\
                     2024-03-16 * \"Valid labels\"\n   ^buyout\n"
                ),
            );
            assert_eq!(ledger.diagnostics.len(), 1, "{invalid}");
            assert!(
                ledger.diagnostics[0].message.contains("line 2"),
                "{invalid}"
            );
            let mut transactions = ledger.transactions();
            assert_eq!(transactions.next().unwrap().links, ["buyout"]);
            assert!(transactions.next().is_none());
        }
    }

    #[test]
    fn parses_every_directive_and_preserves_byte_exact_spans() {
        let transaction = concat!(
            "2025-01-03 ! \"Café; Main Street\" \"Paid \\\"invoice\\\"\" #trip ^ref ; inline\r\n",
            "  source: \"manual\"\r\n",
            "  ? Assets:Broker 1,234.5000 VTI {3.25 USD, 2025-01-01, \"lot\"} @ 3.25 USD\r\n",
            "    ref: \"one; two\"\r\n",
            "\r\n",
            "; comment between postings\r\n",
            "  Assets:Broker 30.00 CAD {{26.10 USD}} @@ 26.10 USD\r\n",
            "  Assets:Broker 1 VTI {10#3 USD}\r\n",
            "  Equity:Opening\r\n",
        );
        let text = [
            "\u{feff}option \"operating_currency\" \"USD\"\r\n",
            "plugin \"example.check\" \"config\"\r\n",
            "2025-01-01 commodity VTI\r\n",
            "  name: \"Fund\"\r\n",
            "2025-01-01 open Assets:Broker VTI,CAD \"FIFO\"\r\n",
            "2025-01-02 pad Assets:Broker Equity:Opening\r\n",
            "2025-01-03 balance Assets:Broker 0.000 ~ 0.003 VTI\r\n",
            transaction,
            "\r\n",
            "2025-01-04 price VTI 3.5 USD\r\n",
            "2025-01-04 note Assets:Broker \"Review\" #todo ^note\r\n",
            "2025-01-04 document Assets:Broker \"invoice.pdf\" #todo ^doc\r\n",
            "2025-01-04 event \"country\" \"US\"\r\n",
            "2025-01-04 query \"Report\" \"SELECT account\"\r\n",
            "2025-01-04 custom \"budget\" Expenses:Food \"monthly\" 42.50 USD\r\n",
            "2025-01-05 close Assets:Broker",
        ]
        .concat();
        let ledger = parse_text("sample.beancount", &text);
        assert_eq!(ledger.diagnostics.len(), 1, "{:?}", ledger.diagnostics);
        assert_eq!(ledger.diagnostics[0].severity, Severity::Warning);
        assert!(ledger.diagnostics[0].message.contains("example.check"));
        assert_eq!(ledger.manifest[0].lines, 24);
        assert_eq!(
            ledger.entries.iter().map(Entry::kind).collect::<Vec<_>>(),
            [
                EntryKind::Commodity,
                EntryKind::Open,
                EntryKind::Pad,
                EntryKind::Balance,
                EntryKind::Transaction,
                EntryKind::Price,
                EntryKind::Note,
                EntryKind::Document,
                EntryKind::Event,
                EntryKind::Query,
                EntryKind::Custom,
                EntryKind::Close,
            ]
        );
        assert_eq!(ledger.options[0].value, "USD");
        assert_eq!(ledger.plugins[0].config.as_deref(), Some("config"));
        let Entry::Balance(balance) = &ledger.entries[3] else {
            panic!("expected balance")
        };
        assert_eq!(balance.amount_precision, Some(3));
        assert_eq!(
            balance.tolerance,
            Some(Decimal::parse_str("0.003").unwrap())
        );
        let tx = ledger.transactions().next().unwrap();
        assert_eq!(tx.span.file, Path::new("sample.beancount"));
        assert_eq!((tx.span.line, tx.span.end_line), (8, 16));
        assert_eq!(tx.span.raw_text, transaction);
        assert_eq!(tx.payee.as_deref(), Some("Café; Main Street"));
        assert_eq!(tx.narration, "Paid \"invoice\"");
        assert_eq!(tx.tags, ["trip"]);
        assert_eq!(tx.links, ["ref"]);
        assert_eq!(tx.metadata, [("source".to_owned(), "manual".to_owned())]);
        let first = &tx.postings[0];
        assert_eq!(first.flag, Some('?'));
        assert_eq!(first.units_precision, Some(4));
        assert_eq!(first.metadata, [("ref".to_owned(), "one; two".to_owned())]);
        let cost = first.cost.as_ref().unwrap();
        assert_eq!(cost.label.as_deref(), Some("lot"));
        assert_eq!(cost.date, NaiveDate::from_ymd_opt(2025, 1, 1));
        assert_eq!(
            cost.unit_cost.as_ref().unwrap().number,
            Decimal::parse_str("3.25").unwrap()
        );
        assert!(!first.price.as_ref().unwrap().is_total);
        assert_eq!(
            tx.postings[1]
                .cost
                .as_ref()
                .unwrap()
                .total_cost
                .as_ref()
                .unwrap()
                .number,
            Decimal::parse_str("26.1").unwrap()
        );
        assert!(tx.postings[1].price.as_ref().unwrap().is_total);
        let compound = tx.postings[2].cost.as_ref().unwrap();
        assert_eq!(
            compound.unit_cost.as_ref().unwrap().number,
            Decimal::from(10_i64)
        );
        assert_eq!(
            compound.total_cost.as_ref().unwrap().number,
            Decimal::from(3_i64)
        );
        assert!(tx.postings[3].units.is_none());
        let Entry::Custom(custom) = &ledger.entries[10] else {
            panic!("expected custom")
        };
        assert_eq!(custom.values, ["Expenses:Food", "monthly", "42.50 USD"]);
        assert_eq!(
            ledger.entries[11].span().raw_text,
            "2025-01-05 close Assets:Broker"
        );
    }

    #[test]
    fn includes_are_sorted_relative_scoped_and_watchable() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("ledger[local]");
        let year_dir = directory.join("years");
        fs::create_dir_all(&year_dir).unwrap();
        let root = directory.join("main.beancount");
        let nested = concat!(
            "include \"../main.beancount\"\n",
            "2025-01-01 * \"Second\"\n",
        );
        fs::write(year_dir.join("b.beancount"), nested).unwrap();
        fs::write(year_dir.join("a.beancount"), "2025-01-01 * \"First\"\n").unwrap();
        fs::write(
            &root,
            concat!(
                "pushtag #root\n",
                "pushmeta project: \"outer\"\n",
                "pushmeta project: \"inner\"\n",
                "include \"years/*.beancount\"\n",
                "include \"years/a.beancount\"\n",
                "include \"later.beancount\"\n",
                "2025-01-02 * \"Third\"\n",
                "  project: \"local\"\n",
                "popmeta project:\n",
                "2025-01-03 * \"Fourth\"\n",
                "popmeta project:\n",
                "poptag #root\n",
                "2025-01-04 * \"Fifth\"\n",
            ),
        )
        .unwrap();
        let ledger = parse(&root);
        let tx: Vec<_> = ledger.transactions().collect();
        assert_eq!(
            tx.iter()
                .map(|tx| tx.narration.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second", "Third", "Fourth", "Fifth"]
        );
        assert!(tx[1].tags.is_empty());
        assert_eq!(tx[2].tags, ["root"]);
        assert_eq!(tx[2].metadata[0].1, "local");
        assert_eq!(tx[3].metadata[0].1, "outer");
        assert!(tx[4].tags.is_empty() && tx[4].metadata.is_empty());
        assert_eq!(ledger.diagnostics.len(), 2, "{:?}", ledger.diagnostics);
        assert!(ledger.diagnostics[0].message.contains("include cycle"));
        assert_eq!(
            ledger.diagnostics[0].span.raw_text,
            "include \"../main.beancount\"\n"
        );
        assert!(ledger.diagnostics[1].message.contains("matched no files"));
        assert_eq!(ledger.manifest.len(), 3);
        let file = &ledger.manifest[2];
        let digest: [u8; 32] = Sha256::digest(nested.as_bytes()).into();
        assert_eq!(file.path, year_dir.join("b.beancount"));
        assert_eq!(file.sha256, digest);
        let delayed = ledger
            .include_patterns
            .iter()
            .find(|entry| entry.pattern.ends_with("later.beancount"))
            .unwrap();
        assert!(delayed.paths.is_empty());
        let later = directory.join("later.beancount");
        fs::write(&later, "").unwrap();
        assert_eq!(include_matches(&delayed.pattern).unwrap(), [later]);
        let wildcard = &ledger.include_patterns[0];
        let added = year_dir.join("c.beancount");
        fs::write(&added, "").unwrap();
        assert_eq!(
            include_matches(&wildcard.pattern).unwrap(),
            [
                year_dir.join("a.beancount"),
                year_dir.join("b.beancount"),
                added
            ]
        );
    }

    #[test]
    fn recovers_after_invalid_headers_postings_and_unterminated_strings() {
        let virtual_path = Path::new("recovery.beancount");
        let rejected = concat!(
            "2025-01-03 * \"rejected\"\r\n",
            "  Assets:Cash broken USD\r\n",
            "; keep this comment with the rejected posting\r\n",
            "  Expenses:Food 1 USD\r\n",
            "  Assets:Cash\r\n",
        );
        let ledger = parse_text(
            virtual_path,
            &[
                "2025-13-01 open Assets:Cash USD\n",
                "2025-01-01 * \"unterminated\n",
                "2025-01-02 query \"Multiline\" \"SELECT account\n",
                "  WHERE currency = 'USD';\n",
                "\"\n",
                rejected,
                "2025-01-04 balance Assets:Cash 0.00 ~ -0.01 USD\n",
                "2025-01-04 close Assets:Cash",
            ]
            .concat(),
        );
        assert_eq!(
            ledger
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.span.line)
                .collect::<Vec<_>>(),
            [1, 2, 6, 11]
        );
        assert_eq!(
            ledger.diagnostics[2].span,
            span(virtual_path, 6, 10, rejected)
        );
        assert!(ledger.diagnostics[2].message.contains("line 7"));
        let Entry::Query(query) = &ledger.entries[0] else {
            panic!("expected query")
        };
        assert_eq!((query.span.line, query.span.end_line), (3, 5));
        assert_eq!(
            query.query_string,
            "SELECT account\n  WHERE currency = 'USD';\n"
        );
        assert!(ledger.transactions().next().is_none());
        assert_eq!(ledger.counts.transaction, 0);
        assert_eq!(ledger.entries.last().unwrap().kind(), EntryKind::Close);
    }

    #[test]
    fn rejects_transaction_with_malformed_posting_metadata_before_booking() {
        let accounts = concat!(
            "2025-01-01 open Expenses:Food USD\r\n",
            "2025-01-01 open Assets:Cash USD\r\n",
        );
        let bad = concat!(
            "2025-01-01 * \"Rejected metadata\"\r\n",
            "  Expenses:Food 19.80 USD\r\n",
            "    receipt: 10 USD unexpected\r\n",
            "  Assets:Cash\r\n",
        );
        let good = concat!(
            "2025-01-02 * \"Next valid transaction\"\r\n",
            "  Expenses:Food 1.20 USD\r\n",
            "    cleared: TRUE\r\n",
            "    receipt: 1.20 USD\r\n",
            "  Assets:Cash\r\n",
        );
        let path = Path::new("metadata.beancount");
        let mut ledger = parse_text(path, &[accounts, bad, good].concat());
        crate::book(&mut ledger);
        assert_eq!(ledger.diagnostics.len(), 1, "{:?}", ledger.diagnostics);
        assert_eq!(ledger.diagnostics[0].severity, Severity::Error);
        assert_eq!(ledger.diagnostics[0].span, span(path, 3, 6, bad));
        assert!(ledger.diagnostics[0].message.contains("line 5"));
        let mut transactions = ledger.transactions();
        let tx = transactions.next().unwrap();
        assert!(transactions.next().is_none());
        assert_eq!(tx.span.raw_text, good);
        assert_eq!(
            tx.postings[0].metadata,
            [
                ("cleared".to_owned(), "TRUE".to_owned()),
                ("receipt".to_owned(), "1.20 USD".to_owned()),
            ]
        );
        assert_eq!(
            tx.postings[1].running_balance,
            Some(Decimal::parse_str("-1.20").unwrap())
        );
    }

    #[test]
    fn evaluates_exact_posting_expressions_before_interpolating() {
        let mut ledger = parse_text(
            "arithmetic.beancount",
            concat!(
                "2025-01-01 open Expenses:Food USD\n",
                "2025-01-01 open Expenses:Fees USD\n",
                "2025-01-01 open Assets:Cash USD\n",
                "2025-01-01 * \"Meals with fees\"\n",
                "  Expenses:Food + (10.00 + 2*2.50) USD\n",
                "  Expenses:Fees - -1,234.5000 / (3 + 1) USD\n",
                "  Assets:Cash\n",
            ),
        );
        crate::book(&mut ledger);
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let tx = ledger.transactions().next().unwrap();
        let amounts: Vec<_> = tx
            .postings
            .iter()
            .map(|posting| posting.units.as_ref().unwrap().number)
            .collect();
        assert_eq!(
            amounts,
            ["15", "308.625", "-323.625"].map(|s| Decimal::parse_str(s).unwrap())
        );
        assert_eq!(tx.postings[0].units_precision, Some(2));
        assert_eq!(tx.postings[1].units_precision, Some(4));
        assert!(tx.postings[2].inferred);
    }

    #[test]
    fn evaluates_cost_and_price_amounts_and_preserves_numeric_boundaries() {
        let ledger = parse_text(
            "costs.beancount",
            concat!(
                "2025-01-01 * \"Quotes and costs\"\n",
                "  Assets:Broker -(2--1) /6E {(2 + 3.00)# +(6/4) USD} @ + (5 - .5) USD\n",
                "  Assets:Broker 1 VTI {{15.00 / 2 USD}} @@ 6/4/2 USD\n",
                "  Assets:Cash - 170141183460469231731687303715884105728 USD\n",
                "  Assets:Cash 1 / 8 USD\n",
            ),
        );
        assert!(ledger.diagnostics.is_empty(), "{:?}", ledger.diagnostics);
        let tx = ledger.transactions().next().unwrap();
        let first = &tx.postings[0];
        let units = first.units.as_ref().unwrap();
        assert_eq!(units.number, Decimal::from(-3));
        assert_eq!(units.commodity, "/6E");
        let cost = first.cost.as_ref().unwrap();
        assert_eq!(cost.unit_cost.as_ref().unwrap().number, Decimal::from(5));
        assert_eq!(
            cost.total_cost.as_ref().unwrap().number,
            Decimal::parse_str("1.5").unwrap()
        );
        let price = first.price.as_ref().unwrap();
        assert_eq!(price.amount.number, Decimal::parse_str("4.5").unwrap());
        assert!(!price.is_total);
        let second = &tx.postings[1];
        assert_eq!(
            second
                .cost
                .as_ref()
                .unwrap()
                .total_cost
                .as_ref()
                .unwrap()
                .number,
            Decimal::parse_str("7.5").unwrap()
        );
        let price = second.price.as_ref().unwrap();
        assert_eq!(price.amount.number, Decimal::parse_str(".75").unwrap());
        assert!(price.is_total);
        assert_eq!(
            tx.postings[2].units.as_ref().unwrap().number,
            Decimal::new(i128::MIN, 0).unwrap()
        );
        assert_eq!(tx.postings[3].units_precision, Some(3));
    }

    #[test]
    fn rejects_invalid_or_unrepresentable_arithmetic_with_the_exact_reason() {
        let deep = format!("{}1{}", "(".repeat(1000), ")".repeat(1000));
        let cases = [
            ("1/3", "no exact decimal result"),
            ("1/(2-2)", "division by zero"),
            (
                "170141183460469231731687303715884105727+1",
                "decimal overflow",
            ),
            (
                "-(-170141183460469231731687303715884105728)",
                "decimal overflow",
            ),
            (
                "0.0000000011*0.0000000011",
                "exceeds eighteen fractional digits",
            ),
            ("(1+2", "expected ')'"),
            ("1+2)", "unexpected ')'"),
            ("1+*2", "expected a number"),
            ("12,34.00", "invalid decimal"),
            (deep.as_str(), "parenthesized groups"),
        ];
        for (expression, reason) in cases {
            let raw = format!(
                "2025-01-01 * \"Rejected\"\n  Expenses:Food {expression} USD\n  Assets:Cash\n"
            );
            let next = "2025-01-02 open Assets:Cash USD\n";
            let ledger = parse_text("arithmetic.beancount", &[raw.as_str(), next].concat());
            assert_eq!(ledger.diagnostics.len(), 1, "{expression}");
            let diagnostic = &ledger.diagnostics[0];
            assert!(diagnostic.message.contains(reason), "{diagnostic:?}");
            assert_eq!(diagnostic.span.raw_text, raw);
            assert!(ledger.transactions().next().is_none());
            assert_eq!(ledger.entries[0].span().raw_text, next);
        }
    }

    #[test]
    fn reports_unsupported_roots_and_plugins_with_their_source() {
        let canonical = "option \"name_assets\" \"Assets\"\n";
        let altered = [
            ("name_assets", "Actifs"),
            ("name_liabilities", "Dettes"),
            ("name_equity", "Capitaux"),
            ("name_income", "Revenus"),
            ("name_expenses", "Spending"),
        ];
        let plugin = "plugin \"local.transform\" \"config\"\n";
        let mut text = canonical.to_owned();
        for (key, value) in altered {
            text.push_str(&format!("option \"{key}\" \"{value}\"\n"));
        }
        text.push_str(plugin);
        let ledger = parse_text("options.beancount", &text);
        assert_eq!(ledger.diagnostics.len(), 6);
        for ((key, value), diagnostic) in altered.into_iter().zip(&ledger.diagnostics) {
            assert_eq!(diagnostic.severity, Severity::Error);
            assert!(diagnostic.message.contains("reports may be incomplete"));
            assert_eq!(
                diagnostic.span.raw_text,
                format!("option \"{key}\" \"{value}\"\n")
            );
        }
        let warning = ledger.diagnostics.last().unwrap();
        assert_eq!(warning.severity, Severity::Warning);
        assert!(warning.message.contains("local.transform"));
        assert!(warning.message.contains("not executed"));
        assert_eq!(warning.span.raw_text, plugin);
    }

    #[test]
    fn rejects_unsupported_cost_and_price_inference() {
        for (annotation, reason) in [
            ("{USD}", "Inferred posting costs"),
            ("{10}", "Inferred posting cost commodities"),
            ("@", "Inferred posting prices"),
            ("@@ USD", "Inferred posting prices"),
        ] {
            let raw = format!(
                "2025-01-01 * \"Unsupported\"\n  Assets:Broker 1 VTI {annotation}\n  Assets:Cash\n"
            );
            let ledger = parse_text("unsupported.beancount", &raw);
            assert!(ledger.entries.is_empty(), "{annotation}");
            assert_eq!(ledger.diagnostics.len(), 1);
            let diagnostic = &ledger.diagnostics[0];
            assert_eq!(diagnostic.severity, Severity::Error);
            assert!(diagnostic.message.contains(reason), "{diagnostic:?}");
            assert_eq!(diagnostic.span.raw_text, raw);
        }
    }

    #[test]
    fn unreadable_root_and_bad_encoding_produce_source_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.beancount");
        let missing = parse(&path);
        assert!(missing.entries.is_empty());
        assert_eq!(missing.diagnostics[0].span.file, path);
        assert!(missing.diagnostics[0].message.contains("cannot read"));

        let bytes =
            b"2025-01-01 open Assets:Cash USD\r\n; bad: \xff\r\n2025-01-02 close Assets:Cash";
        fs::write(&path, bytes).unwrap();
        let ledger = parse(&path);
        assert_eq!(ledger.entries[1].span().line, 3);
        assert_eq!(
            ledger.entries[1].span().raw_text,
            "2025-01-02 close Assets:Cash"
        );
        assert_eq!(ledger.diagnostics.len(), 1, "{:?}", ledger.diagnostics);
        assert_eq!(ledger.diagnostics[0].span.line, 2);
        assert!(ledger.diagnostics[0].message.contains("not valid UTF-8"));
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        assert_eq!(ledger.manifest[0].sha256, digest);
        assert_eq!(ledger.manifest[0].lines, 3);
    }
}
