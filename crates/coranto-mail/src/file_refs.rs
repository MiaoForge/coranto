use std::collections::HashSet;

use coranto_core::FileLineRef;

const CODE_EXTENSIONS: &[&str] = &[
    "c", "h", "cc", "cpp", "cxx", "hpp", "rs", "s", "py", "go", "ts", "tsx", "js", "jsx", "mjs",
    "cjs", "md", "rst", "toml", "yaml", "yml", "json", "dts", "dtsi", "kconfig", "sh", "mk",
];

const EXACT_FILENAMES: &[&str] = &["Makefile", "Kconfig", "CMakeLists.txt", "MAINTAINERS"];

/// Extracts deduplicated `path:line` and `path:start-end` code references from
/// email body text while rejecting URLs, times, trailing garbage, and mail headers.
pub fn extract_file_line_refs(body: &str) -> Vec<FileLineRef> {
    let mut refs = Vec::new();
    let mut seen = HashSet::new();

    for line in body.lines() {
        for raw_token in line.split_whitespace() {
            if is_url_like(raw_token) {
                continue;
            }
            let token = trim_wrapping_punctuation(raw_token);
            let Some(file_ref) = parse_file_line_token(token) else {
                continue;
            };
            if seen.insert(file_ref.clone()) {
                refs.push(file_ref);
            }
        }
    }

    refs
}

fn is_url_like(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.contains("://")
        || lower.starts_with("mailto:")
        || lower.starts_with("www.")
        || token.contains('@')
}

/// Strips outer prose punctuation while preserving a leading `./` path prefix
/// and avoiding stripping trailing letters or dangling range hyphens.
fn trim_wrapping_punctuation(raw: &str) -> &str {
    let mut s = raw.trim_start_matches(|c: char| {
        matches!(
            c,
            '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | '`' | ',' | ';' | '!' | '?'
        )
    });
    if !s.starts_with("./") {
        s = s.trim_start_matches('.');
    }
    s.trim_end_matches(|c: char| {
        matches!(
            c,
            '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | '`' | ',' | '.' | ';' | '!' | '?'
        )
    })
}

fn parse_file_line_token(token: &str) -> Option<FileLineRef> {
    // Strip a single trailing colon from compiler diagnostics such as
    // `drivers/foo.c:42:15:` without disturbing `From:` (which loses its only `:`).
    let token = token.strip_suffix(':').unwrap_or(token);
    let (path_raw, rest) = token.split_once(':')?;
    if path_raw.is_empty() || rest.is_empty() {
        return None;
    }
    // Reject paths containing backslashes or schemes.
    if path_raw.contains('\\') {
        return None;
    }
    // Reject bare times like `12:34`.
    if !path_raw.chars().any(|c| c.is_ascii_alphabetic()) {
        return None;
    }

    let (start_line, end_line) = if let Some((line_part, col_part)) = rest.split_once(':') {
        // Compiler diagnostic format `file:line:col`: require strictly numeric
        // line (> 0) and column (no second colon or trailing garbage).
        if line_part.is_empty()
            || col_part.is_empty()
            || !line_part.bytes().all(|b| b.is_ascii_digit())
            || !col_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let line: u32 = line_part.parse().ok()?;
        if line == 0 {
            return None;
        }
        (line, None)
    } else {
        // Validate `rest` strictly so `foo.c:12abc` and `foo.c:12-` are rejected.
        parse_line_range(rest)?
    };

    let path = path_raw.strip_prefix("./").unwrap_or(path_raw);
    if !is_plausible_source_path(path) {
        return None;
    }

    Some(FileLineRef {
        path: path.to_owned(),
        start_line,
        end_line,
    })
}

fn parse_line_range(spec: &str) -> Option<(u32, Option<u32>)> {
    if spec.is_empty() {
        return None;
    }
    let range_sep = if spec.contains('-') {
        Some('-')
    } else if spec.contains('\u{2013}') {
        Some('\u{2013}')
    } else {
        None
    };

    if let Some(sep) = range_sep {
        let (start_s, end_s) = spec.split_once(sep)?;
        if start_s.is_empty()
            || end_s.is_empty()
            || !start_s.bytes().all(|b| b.is_ascii_digit())
            || !end_s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let start: u32 = start_s.parse().ok()?;
        let end: u32 = end_s.parse().ok()?;
        if start == 0 || end < start {
            return None;
        }
        let normalized_end = if end == start { None } else { Some(end) };
        Some((start, normalized_end))
    } else {
        if !spec.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let start: u32 = spec.parse().ok()?;
        if start == 0 {
            return None;
        }
        Some((start, None))
    }
}

fn is_plausible_source_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.ends_with('/') {
        return false;
    }
    if path.contains("..") {
        return false;
    }
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if file_name.is_empty() {
        return false;
    }
    if EXACT_FILENAMES.contains(&file_name) {
        return true;
    }
    if let Some((_stem, ext)) = file_name.rsplit_once('.') {
        let ext_lower = ext.to_ascii_lowercase();
        if CODE_EXTENSIONS.contains(&ext_lower.as_str()) {
            return true;
        }
        if path.contains('/') && !ext_lower.is_empty() && ext_lower.len() <= 8 {
            return ext_lower.bytes().all(|b| b.is_ascii_alphanumeric());
        }
    }
    false
}
