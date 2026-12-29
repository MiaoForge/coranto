use coranto_core::{
    DiffFileDto, DiffFileStatus, DiffHunkDto, DiffLineDto, DiffLineKind, RangeDiffEntryDto,
    RangeDiffEntryStatus,
};

/// Parses a unified diff (from `gh pr diff` or a mailing list patch body) into
/// structured per-file hunks.
///
/// Invariant: within every contiguous changed block (between context lines or
/// hunk boundaries), all deletions appear strictly before all additions while
/// preserving original relative order and exact `old_line` / `new_line` numbers.
pub fn parse_unified_diff(raw: &str) -> Vec<DiffFileDto> {
    let lines: Vec<&str> = raw.lines().collect();
    let mut files = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        // Email signature delimiter outside an active hunk ends the patch.
        if line == "-- " {
            break;
        }
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let (file, next_i) = parse_git_file_section(&lines, i + 1, rest);
            files.push(file);
            i = next_i;
        } else if line.starts_with("--- ")
            && i + 1 < lines.len()
            && lines[i + 1].starts_with("+++ ")
            && i + 2 < lines.len()
            && lines[i + 2].starts_with("@@ ")
        {
            // Fallback for plain unified diffs without a `diff --git` header.
            let (file, next_i) = parse_plain_file_section(&lines, i);
            files.push(file);
            i = next_i;
        } else {
            i += 1;
        }
    }

    files
}

fn parse_git_file_section(
    lines: &[&str],
    start: usize,
    diff_git_args: &str,
) -> (DiffFileDto, usize) {
    let (mut old_path, mut new_path) = parse_diff_git_paths(diff_git_args);
    let mut status = DiffFileStatus::Modified;
    let mut is_new_file = false;
    let mut is_deleted_file = false;
    let mut is_renamed = false;
    let mut is_binary = false;
    let mut old_oid: Option<String> = None;
    let mut new_oid: Option<String> = None;
    let mut hunks = Vec::new();
    let mut additions = 0u32;
    let mut deletions = 0u32;

    let mut i = start;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("diff --git ") {
            break;
        }
        // Email signature delimiter is only recognized OUTSIDE an active hunk.
        if line == "-- " {
            break;
        }
        if line.starts_with("new file mode ") {
            is_new_file = true;
            i += 1;
        } else if line.starts_with("deleted file mode ") {
            is_deleted_file = true;
            i += 1;
        } else if let Some(rest) = line.strip_prefix("rename from ") {
            is_renamed = true;
            old_path = Some(decode_header_raw_path(rest));
            i += 1;
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            is_renamed = true;
            new_path = Some(decode_header_raw_path(rest));
            i += 1;
        } else if let Some(rest) = line.strip_prefix("index ") {
            if let Some((o, n)) = parse_index_oids(rest) {
                old_oid = o;
                new_oid = n;
            }
            i += 1;
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            is_binary = true;
            i += 1;
        } else if let Some(rest) = line.strip_prefix("--- ") {
            old_path = parse_header_path(rest, "a/");
            i += 1;
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            new_path = parse_header_path(rest, "b/");
            i += 1;
        } else if line.starts_with("@@ ") {
            if let Some((hunk, hunk_adds, hunk_dels, next_i)) = parse_hunk(lines, i) {
                additions = additions.saturating_add(hunk_adds);
                deletions = deletions.saturating_add(hunk_dels);
                hunks.push(hunk);
                i = next_i;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }

    if is_binary {
        status = DiffFileStatus::Binary;
    } else if is_new_file || old_path.is_none() {
        status = DiffFileStatus::Added;
    } else if is_deleted_file || new_path.is_none() {
        status = DiffFileStatus::Deleted;
    } else if is_renamed {
        status = DiffFileStatus::Renamed;
    }

    let display_path = new_path
        .clone()
        .or_else(|| old_path.clone())
        .unwrap_or_else(|| "unknown".to_owned());

    (
        DiffFileDto {
            old_path,
            new_path,
            display_path,
            status,
            additions,
            deletions,
            viewed: false,
            old_oid,
            new_oid,
            patch_index: None,
            message_id: None,
            hunks,
        },
        i,
    )
}

fn parse_plain_file_section(lines: &[&str], start: usize) -> (DiffFileDto, usize) {
    let old_path = lines[start]
        .strip_prefix("--- ")
        .and_then(|rest| parse_header_path(rest, "a/"));
    let new_path = lines[start + 1]
        .strip_prefix("+++ ")
        .and_then(|rest| parse_header_path(rest, "b/"));
    let mut hunks = Vec::new();
    let mut additions = 0u32;
    let mut deletions = 0u32;

    let mut i = start + 2;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("diff --git ")
            || (line.starts_with("--- ") && i + 1 < lines.len() && lines[i + 1].starts_with("+++ "))
            || line == "-- "
        {
            break;
        }
        if line.starts_with("@@ ") {
            if let Some((hunk, hunk_adds, hunk_dels, next_i)) = parse_hunk(lines, i) {
                additions = additions.saturating_add(hunk_adds);
                deletions = deletions.saturating_add(hunk_dels);
                hunks.push(hunk);
                i = next_i;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }

    let status = if old_path.is_none() {
        DiffFileStatus::Added
    } else if new_path.is_none() {
        DiffFileStatus::Deleted
    } else {
        DiffFileStatus::Modified
    };
    let display_path = new_path
        .clone()
        .or_else(|| old_path.clone())
        .unwrap_or_else(|| "unknown".to_owned());

    (
        DiffFileDto {
            old_path,
            new_path,
            display_path,
            status,
            additions,
            deletions,
            viewed: false,
            old_oid: None,
            new_oid: None,
            patch_index: None,
            message_id: None,
            hunks,
        },
        i,
    )
}

#[derive(Clone, Copy)]
enum LastLineRef {
    Context(usize),
    Deletion(usize),
    Addition(usize),
}

fn parse_hunk(lines: &[&str], header_idx: usize) -> Option<(DiffHunkDto, u32, u32, usize)> {
    let header = lines[header_idx];
    let (old_start, old_lines, new_start, new_lines) = parse_hunk_header(header)?;

    let mut out_lines: Vec<DiffLineDto> = Vec::new();
    let mut pending_dels: Vec<DiffLineDto> = Vec::new();
    let mut pending_adds: Vec<DiffLineDto> = Vec::new();
    let mut cur_old = old_start;
    let mut cur_new = new_start;
    let mut old_remaining = old_lines;
    let mut new_remaining = new_lines;
    let mut adds = 0u32;
    let mut dels = 0u32;
    let mut last_ref: Option<LastLineRef> = None;

    let flush_pending =
        |out: &mut Vec<DiffLineDto>, d_buf: &mut Vec<DiffLineDto>, a_buf: &mut Vec<DiffLineDto>| {
            out.append(d_buf);
            out.append(a_buf);
        };

    let mut i = header_idx + 1;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("\\ No newline at end of file") {
            match last_ref {
                Some(LastLineRef::Context(idx)) => {
                    if let Some(entry) = out_lines.get_mut(idx) {
                        entry.no_newline_at_eof = true;
                    }
                }
                Some(LastLineRef::Deletion(idx)) => {
                    if let Some(entry) = pending_dels.get_mut(idx) {
                        entry.no_newline_at_eof = true;
                    }
                }
                Some(LastLineRef::Addition(idx)) => {
                    if let Some(entry) = pending_adds.get_mut(idx) {
                        entry.no_newline_at_eof = true;
                    }
                }
                None => {}
            }
            i += 1;
            continue;
        }

        // Stop strictly when both old and new line counts declared in the hunk
        // header have been consumed. Do NOT stop on `"-- "` inside an active
        // hunk because deleting a line containing `"- "` emits `"-- "`.
        if old_remaining == 0 && new_remaining == 0 {
            break;
        }

        if let Some(content) = line.strip_prefix('-') {
            if old_remaining == 0 {
                break;
            }
            let line_dto = DiffLineDto {
                kind: DiffLineKind::Deletion,
                old_line: Some(cur_old),
                new_line: None,
                content: content.to_owned(),
                no_newline_at_eof: false,
            };
            let idx = pending_dels.len();
            pending_dels.push(line_dto);
            last_ref = Some(LastLineRef::Deletion(idx));
            cur_old = cur_old.saturating_add(1);
            old_remaining = old_remaining.saturating_sub(1);
            dels = dels.saturating_add(1);
            i += 1;
        } else if let Some(content) = line.strip_prefix('+') {
            if new_remaining == 0 {
                break;
            }
            let line_dto = DiffLineDto {
                kind: DiffLineKind::Addition,
                old_line: None,
                new_line: Some(cur_new),
                content: content.to_owned(),
                no_newline_at_eof: false,
            };
            let idx = pending_adds.len();
            pending_adds.push(line_dto);
            last_ref = Some(LastLineRef::Addition(idx));
            cur_new = cur_new.saturating_add(1);
            new_remaining = new_remaining.saturating_sub(1);
            adds = adds.saturating_add(1);
            i += 1;
        } else if let Some(content) = line.strip_prefix(' ') {
            if old_remaining == 0 || new_remaining == 0 {
                break;
            }
            flush_pending(&mut out_lines, &mut pending_dels, &mut pending_adds);
            let idx = out_lines.len();
            out_lines.push(DiffLineDto {
                kind: DiffLineKind::Context,
                old_line: Some(cur_old),
                new_line: Some(cur_new),
                content: content.to_owned(),
                no_newline_at_eof: false,
            });
            last_ref = Some(LastLineRef::Context(idx));
            cur_old = cur_old.saturating_add(1);
            cur_new = cur_new.saturating_add(1);
            old_remaining = old_remaining.saturating_sub(1);
            new_remaining = new_remaining.saturating_sub(1);
            i += 1;
        } else if line.is_empty() && old_remaining > 0 && new_remaining > 0 {
            // Some mailers strip the trailing single space on blank context lines.
            flush_pending(&mut out_lines, &mut pending_dels, &mut pending_adds);
            let idx = out_lines.len();
            out_lines.push(DiffLineDto {
                kind: DiffLineKind::Context,
                old_line: Some(cur_old),
                new_line: Some(cur_new),
                content: String::new(),
                no_newline_at_eof: false,
            });
            last_ref = Some(LastLineRef::Context(idx));
            cur_old = cur_old.saturating_add(1);
            cur_new = cur_new.saturating_add(1);
            old_remaining = old_remaining.saturating_sub(1);
            new_remaining = new_remaining.saturating_sub(1);
            i += 1;
        } else {
            break;
        }
    }

    flush_pending(&mut out_lines, &mut pending_dels, &mut pending_adds);

    Some((
        DiffHunkDto {
            header: header.to_owned(),
            old_start,
            old_lines,
            new_start,
            new_lines,
            lines: out_lines,
        },
        adds,
        dels,
        i,
    ))
}

fn parse_hunk_header(header: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = header.strip_prefix("@@ -")?;
    let (old_part, after_old) = rest.split_once(" +")?;
    let (new_part, _tail) = after_old.split_once(" @@")?;
    let (old_start, old_lines) = parse_range(old_part)?;
    let (new_start, new_lines) = parse_range(new_part)?;
    Some((old_start, old_lines, new_start, new_lines))
}

fn parse_range(part: &str) -> Option<(u32, u32)> {
    if let Some((start_s, count_s)) = part.split_once(',') {
        Some((start_s.parse().ok()?, count_s.parse().ok()?))
    } else {
        Some((part.parse().ok()?, 1))
    }
}

/// Parses `index <old>..<new> [<mode>]`, accepting strictly 4..=64 ASCII hex
/// OIDs and mapping all-zero OIDs (file creation/deletion) to `None`.
fn parse_index_oids(rest: &str) -> Option<(Option<String>, Option<String>)> {
    let range_tok = rest.split_whitespace().next()?;
    let (old_raw, new_raw) = range_tok.split_once("..")?;
    let clean = |s: &str| {
        if s.len() < 4 || s.len() > 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        if s.bytes().all(|b| b == b'0') {
            return None;
        }
        Some(s.to_owned())
    };
    Some((clean(old_raw), clean(new_raw)))
}

fn parse_header_path(raw: &str, strip_prefix: &str) -> Option<String> {
    let token = if raw.starts_with('"') {
        let (tok, _rest) = take_c_quoted_token(raw)?;
        decode_c_quoted_bytes(tok)
    } else {
        // Strip optional timestamp suffix after a tab (e.g. `--- a/foo.c\t2026-...`).
        let path_tok = raw.split('\t').next().unwrap_or(raw);
        if path_tok == "/dev/null" {
            return None;
        }
        path_tok.to_owned()
    };

    if token == "/dev/null" {
        return None;
    }
    Some(
        token
            .strip_prefix(strip_prefix)
            .unwrap_or(&token)
            .to_owned(),
    )
}

fn decode_header_raw_path(raw: &str) -> String {
    if raw.starts_with('"') {
        if let Some((tok, _)) = take_c_quoted_token(raw) {
            return decode_c_quoted_bytes(tok);
        }
    }
    raw.to_owned()
}

/// Parses both path arguments of `diff --git <old> <new>`, supporting Git's
/// C-quoted octal UTF-8 escapes and filenames containing spaces.
pub(crate) fn parse_diff_git_paths(args: &str) -> (Option<String>, Option<String>) {
    let trimmed = args.trim_start();
    if trimmed.starts_with('"') {
        let Some((old_tok, after_old)) = take_c_quoted_token(trimmed) else {
            return (None, None);
        };
        let old_decoded = decode_c_quoted_bytes(old_tok);
        let old = old_decoded
            .strip_prefix("a/")
            .unwrap_or(&old_decoded)
            .to_owned();

        let rest = after_old.trim_start();
        let new_decoded = if rest.starts_with('"') {
            take_c_quoted_token(rest)
                .map(|(t, _)| decode_c_quoted_bytes(t))
                .unwrap_or_else(|| rest.to_owned())
        } else {
            rest.to_owned()
        };
        let new = new_decoded
            .strip_prefix("b/")
            .unwrap_or(&new_decoded)
            .to_owned();
        return (Some(old), Some(new));
    }

    if let Some(rest) = trimmed.strip_prefix("a/") {
        if let Some((left, right)) = rest.split_once(" \"b/") {
            let new_raw = format!("\"b/{right}");
            let new_decoded = decode_header_raw_path(&new_raw);
            return (
                Some(left.to_owned()),
                Some(
                    new_decoded
                        .strip_prefix("b/")
                        .unwrap_or(&new_decoded)
                        .to_owned(),
                ),
            );
        }
        if let Some((left, right)) = rest.split_once(" b/") {
            let right_decoded = decode_header_raw_path(right);
            return (
                Some(left.to_owned()),
                Some(
                    right_decoded
                        .strip_prefix("b/")
                        .unwrap_or(&right_decoded)
                        .to_owned(),
                ),
            );
        }
    }

    let mut parts = trimmed.split_whitespace();
    let old = parts
        .next()
        .map(decode_header_raw_path)
        .map(|s| s.strip_prefix("a/").unwrap_or(&s).to_owned());
    let new = parts
        .next()
        .map(decode_header_raw_path)
        .map(|s| s.strip_prefix("b/").unwrap_or(&s).to_owned());
    (old, new)
}

/// Splits one leading C-quoted token (`"..."`) respecting backslash escapes.
fn take_c_quoted_token(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut i = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
            }
            b'"' => {
                let end = i + 1;
                return Some((&s[..end], &s[end..]));
            }
            _ => i += 1,
        }
    }
    None
}

/// Decodes Git's C-quoted path format (`\344\270\255`, `\t`, `\"`, `\\`, etc.)
/// into UTF-8 bytes without stripping legitimate leading/trailing spaces.
fn decode_c_quoted_bytes(quoted: &str) -> String {
    let Some(inner) = quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return quoted.to_owned();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            match next {
                b'a' => {
                    out.push(0x07);
                    i += 2;
                }
                b'b' => {
                    out.push(0x08);
                    i += 2;
                }
                b'f' => {
                    out.push(0x0c);
                    i += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                }
                b'v' => {
                    out.push(0x0b);
                    i += 2;
                }
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                }
                b'"' => {
                    out.push(b'"');
                    i += 2;
                }
                b'0'..=b'7' if i + 3 < bytes.len() => {
                    let b1 = bytes[i + 1];
                    let b2 = bytes[i + 2];
                    let b3 = bytes[i + 3];
                    if (b'0'..=b'7').contains(&b2) && (b'0'..=b'7').contains(&b3) {
                        let val = u16::from(b1 - b'0') * 64
                            + u16::from(b2 - b'0') * 8
                            + u16::from(b3 - b'0');
                        if let Ok(byte) = u8::try_from(val) {
                            out.push(byte);
                            i += 4;
                            continue;
                        }
                    }
                    out.push(next);
                    i += 2;
                }
                other => {
                    out.push(other);
                    i += 2;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `git range-diff --no-color` output into structured commit entries.
pub fn parse_range_diff(raw_output: &str) -> Vec<RangeDiffEntryDto> {
    let mut entries: Vec<RangeDiffEntryDto> = Vec::new();
    let mut current: Option<RangeDiffEntryDto> = None;

    for line in raw_output.lines() {
        if let Some(entry) = parse_range_diff_header(line) {
            if let Some(prev) = current.take() {
                entries.push(prev);
            }
            current = Some(entry);
        } else if let Some(ref mut cur) = current {
            if !cur.raw_diff.is_empty() || !line.is_empty() {
                if !cur.raw_diff.is_empty() {
                    cur.raw_diff.push('\n');
                }
                cur.raw_diff.push_str(line);
            }
        }
    }
    if let Some(last) = current {
        entries.push(last);
    }
    entries
}

fn parse_range_diff_header(line: &str) -> Option<RangeDiffEntryDto> {
    // `git range-diff` indents diff-body lines by 4 spaces (`"    "`), while
    // right-aligning commit indices with 1–3 leading spaces when a range has
    // 10+ commits (e.g. ` 1:  abc1234 =  1:  def5678 title`). Reject tabs,
    // other leading whitespace, and 4+ leading spaces so diff bodies never
    // split entries.
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces >= 4 || line[leading_spaces..].starts_with(|c: char| c.is_whitespace()) {
        return None;
    }
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 5 {
        return None;
    }
    let old_idx_tok = tokens[0].strip_suffix(':')?;
    let old_sha_tok = tokens[1];
    let status = match tokens[2] {
        "=" => RangeDiffEntryStatus::Equal,
        "!" => RangeDiffEntryStatus::Modified,
        "<" => RangeDiffEntryStatus::Removed,
        ">" => RangeDiffEntryStatus::Added,
        _ => return None,
    };
    let new_idx_tok = tokens[3].strip_suffix(':')?;
    let new_sha_tok = tokens[4];

    let parse_idx = |t: &str| -> Option<Option<u32>> {
        if t == "-" {
            Some(None)
        } else {
            t.parse::<u32>().ok().map(Some)
        }
    };
    let parse_sha = |t: &str| -> Option<Option<String>> {
        if !t.is_empty() && t.bytes().all(|b| b == b'-') {
            Some(None)
        } else if t.len() >= 4 && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
            Some(Some(t.to_owned()))
        } else {
            None
        }
    };

    let old_index = parse_idx(old_idx_tok)?;
    let new_index = parse_idx(new_idx_tok)?;
    let old_sha = parse_sha(old_sha_tok)?;
    let new_sha = parse_sha(new_sha_tok)?;
    let title = if tokens.len() > 5 {
        tokens[5..].join(" ")
    } else {
        String::new()
    };

    Some(RangeDiffEntryDto {
        old_index,
        old_sha,
        new_index,
        new_sha,
        status,
        title,
        raw_diff: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_strict_deletion_before_addition_and_preserves_line_numbers() {
        let diff = r#"diff --git a/src/a.c b/src/a.c
index 1111111..2222222 100644
--- a/src/a.c
+++ b/src/a.c
@@ -10,4 +10,4 @@ int main(void) {
 ctx1();
-del1();
+add1();
-del2();
+add2();
 ctx2();
"#;
        let files = parse_unified_diff(diff);
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(f.display_path, "src/a.c");
        assert_eq!(f.old_oid.as_deref(), Some("1111111"));
        assert_eq!(f.new_oid.as_deref(), Some("2222222"));
        assert_eq!(f.additions, 2);
        assert_eq!(f.deletions, 2);
        let lines = &f.hunks[0].lines;
        let kinds: Vec<DiffLineKind> = lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DiffLineKind::Context,
                DiffLineKind::Deletion,
                DiffLineKind::Deletion,
                DiffLineKind::Addition,
                DiffLineKind::Addition,
                DiffLineKind::Context,
            ]
        );
        assert_eq!(lines[1].old_line, Some(11));
        assert_eq!(lines[1].content, "del1();");
        assert_eq!(lines[2].old_line, Some(12));
        assert_eq!(lines[2].content, "del2();");
        assert_eq!(lines[3].new_line, Some(11));
        assert_eq!(lines[3].content, "add1();");
        assert_eq!(lines[4].new_line, Some(12));
        assert_eq!(lines[4].content, "add2();");
    }

    #[test]
    fn does_not_truncate_hunk_on_deleted_dash_space_line() {
        let diff = "diff --git a/notes.txt b/notes.txt\n\
deleted file mode 100644\n\
index abc1234..0000000\n\
--- a/notes.txt\n\
+++ /dev/null\n\
@@ -1,3 +0,0 @@\n\
-first\n\
-- \n\
-last\n\
diff --git a/next.txt b/next.txt\n\
new file mode 100644\n\
index 0000000..def5678\n\
--- /dev/null\n\
+++ b/next.txt\n\
@@ -0,0 +1 @@\n\
+kept\n";
        let files = parse_unified_diff(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].deletions, 3);
        assert_eq!(files[0].hunks[0].lines[0].content, "first");
        assert_eq!(files[0].hunks[0].lines[1].content, "- ");
        assert_eq!(files[0].hunks[0].lines[2].content, "last");
        assert_eq!(files[1].display_path, "next.txt");
        assert_eq!(files[1].additions, 1);
    }

    #[test]
    fn decodes_c_quoted_utf8_spaces_and_ignores_non_hex_oids() {
        let diff = r#"diff --git "a/docs/\346\265\213\350\257\225 \346\226\207\344\273\266.md" "b/docs/\346\265\213\350\257\225 \346\226\207\344\273\266.md"
index HEAD..main 100644
--- "a/docs/\346\265\213\350\257\225 \346\226\207\344\273\266.md"
+++ "b/docs/\346\265\213\350\257\225 \346\226\207\344\273\266.md"
@@ -1 +1 @@
-old
+new
diff --git "a/ lead.txt" "b/ lead.txt"
new file mode 100644
index 0000000..1234abcd
Binary files /dev/null and "b/ lead.txt" differ
"#;
        let files = parse_unified_diff(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].display_path, "docs/测试 文件.md");
        assert_eq!(files[0].old_oid, None, "non-hex OID must be ignored");
        assert_eq!(files[0].new_oid, None, "non-hex OID must be ignored");
        assert_eq!(files[1].display_path, " lead.txt");
        assert_eq!(files[1].status, DiffFileStatus::Binary);
        assert_eq!(files[1].new_oid.as_deref(), Some("1234abcd"));
    }

    #[test]
    fn handles_added_deleted_renamed_binary_and_no_newline() {
        let diff = r#"diff --git a/old.c b/new.c
similarity index 100%
rename from old.c
rename to new.c
diff --git a/added.txt b/added.txt
new file mode 100644
index 0000000..abcdef1
--- /dev/null
+++ b/added.txt
@@ -0,0 +1 @@
+hello
\ No newline at end of file
diff --git a/img.png b/img.png
index 1234567..89abcde 100644
Binary files a/img.png and b/img.png differ
"#;
        let files = parse_unified_diff(diff);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, DiffFileStatus::Renamed);
        assert_eq!(files[0].old_path.as_deref(), Some("old.c"));
        assert_eq!(files[0].new_path.as_deref(), Some("new.c"));
        assert_eq!(files[1].status, DiffFileStatus::Added);
        assert_eq!(files[1].old_oid, None);
        assert_eq!(files[1].new_oid.as_deref(), Some("abcdef1"));
        assert!(files[1].hunks[0].lines[0].no_newline_at_eof);
        assert_eq!(files[2].status, DiffFileStatus::Binary);
    }

    #[test]
    fn parses_range_diff_entries() {
        let raw = r#"1:  abc1234 = 1:  def5678 sched: identical commit
2:  1112223 ! 2:  4445556 sched: tweak delta
    @@ -10,2 +10,2 @@
    -old
    +new
-:  ------- > 3:  7778889 sched: add test
4:  aaa0001 < -:  ------- sched: drop unused
"#;
        let entries = parse_range_diff(raw);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].status, RangeDiffEntryStatus::Equal);
        assert_eq!(entries[1].status, RangeDiffEntryStatus::Modified);
        assert!(entries[1].raw_diff.contains("+new"));
        assert_eq!(entries[2].status, RangeDiffEntryStatus::Added);
        assert_eq!(entries[2].old_index, None);
        assert_eq!(entries[2].new_index, Some(3));
        assert_eq!(entries[3].status, RangeDiffEntryStatus::Removed);
        assert_eq!(entries[3].new_index, None);
    }

    #[test]
    fn stops_at_email_signature_delimiter_outside_hunk_and_rejects_indented_range_diff_headers() {
        let email_with_sig = "Patch intro\n\
diff --git a/real.c b/real.c\n\
index 1111111..2222222 100644\n\
--- a/real.c\n\
+++ b/real.c\n\
@@ -1 +1 @@\n\
-old\n\
+new\n\
-- \n\
diff --git a/sig.c b/sig.c\n\
--- a/sig.c\n\
+++ b/sig.c\n\
@@ -1 +1 @@\n\
-ignored\n\
+ignored\n";
        let files = parse_unified_diff(email_with_sig);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].display_path, "real.c");

        let raw_rd = concat!(
            "1:  abc1234 ! 1:  def5678 sched: real commit\n",
            "    @@ -1 +1 @@\n",
            "    1:  1112223 ! 1:  4445556 indented fake header\n",
            "1:  NOTHEX ! 1:  ALSOBAD invalid oid header\n",
            "    +kept inside entry 1\n",
            "-:  ------- > 2:  7778889 sched: second commit\n",
        );
        let entries = parse_range_diff(raw_rd);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "sched: real commit");
        assert!(entries[0].raw_diff.contains("indented fake header"));
        assert!(entries[0].raw_diff.contains("invalid oid header"));
        assert_eq!(entries[1].title, "sched: second commit");
        assert_eq!(entries[1].status, RangeDiffEntryStatus::Added);
    }

    #[test]
    fn accepts_git_space_padded_range_diff_headers_for_10_plus_commits() {
        let mut raw = String::new();
        for idx in 1..=12u32 {
            raw.push_str(&format!(
                "{idx:2}:  abc{idx:04x} = {idx:2}:  def{idx:04x} commit {idx}\n"
            ));
            if idx == 1 {
                raw.push_str("    @@ -1 +1 @@\n");
                raw.push_str("    1:  1112223 ! 1:  4445556 indented body line\n");
                raw.push_str("\t1:  1112223 ! 1:  4445556 tab-indented body line\n");
            }
        }
        raw.push_str(" -:  ------- > 13:  fedcba9 added thirteenth\n");

        let entries = parse_range_diff(&raw);
        assert_eq!(entries.len(), 13);
        assert_eq!(entries[0].old_index, Some(1));
        assert_eq!(entries[0].new_index, Some(1));
        assert_eq!(entries[0].title, "commit 1");
        assert!(entries[0].raw_diff.contains("indented body line"));
        assert!(entries[0].raw_diff.contains("tab-indented body line"));
        assert_eq!(entries[9].old_index, Some(10));
        assert_eq!(entries[11].old_index, Some(12));
        assert_eq!(entries[12].old_index, None);
        assert_eq!(entries[12].new_index, Some(13));
        assert_eq!(entries[12].status, RangeDiffEntryStatus::Added);
    }
}
