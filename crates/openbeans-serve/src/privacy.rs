use std::{borrow::Cow, path::Path, sync::LazyLock};

use regex::Regex;

// Applied both to public free text (including verbatim source and diagnostics)
// and as a final guard on encoded JSON and CSV. Delimiters are never consumed.
static HOME_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"/(?:home|Users)/[^/\s\\\"'<>:,;\[\]{}()]+"#).expect("valid home path pattern")
});

pub(crate) fn scrub(text: &str) -> Cow<'_, str> {
    HOME_PATH.replace_all(text, "~")
}

pub(crate) fn relative(root: &Path, path: &Path) -> String {
    if let Some(relative) = root
        .parent()
        .and_then(|parent| path.strip_prefix(parent).ok())
    {
        return relative.to_string_lossy().into_owned();
    }
    path.file_name().map_or_else(
        || "(unknown file)".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}
