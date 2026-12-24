//! Rust source with everything that is not code blanked out.
//!
//! A `#[test] fn` inside a comment or a string literal looks the same
//! as a real one line by line. [`code_only`] replaces comments, string
//! literals and character literals by spaces and keeps every line
//! break, so a line-based search sees code alone.

/// `source` with comments and literals replaced by spaces.
///
/// Expects source that compiles. An unterminated comment or literal
/// blanks the rest of the text.
pub(super) fn code_only(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let skipped = non_code_len(rest);
        if skipped == 0 {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        } else {
            let (blanked, tail) = rest.split_at(skipped);
            out.extend(blanked.chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
            rest = tail;
        }
    }
    out
}

/// Length in bytes of the comment or literal that `rest` starts with,
/// 0 when it starts with code.
fn non_code_len(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    match bytes {
        [b'/', b'/', ..] => rest.find('\n').unwrap_or(rest.len()),
        [b'/', b'*', ..] => block_comment_len(bytes),
        [b'"', ..] => string_len(bytes),
        [b'r', b'"' | b'#', ..] => raw_string_len(rest),
        [b'\'', ..] => char_literal_len(rest),
        _ => 0,
    }
}

/// Block comments nest.
fn block_comment_len(bytes: &[u8]) -> usize {
    let mut depth = 0usize;
    let mut at = 0;
    while at < bytes.len() {
        match &bytes[at..] {
            [b'/', b'*', ..] => {
                depth += 1;
                at += 2;
            }
            [b'*', b'/', ..] => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return at;
                }
            }
            _ => at += 1,
        }
    }
    bytes.len()
}

fn string_len(bytes: &[u8]) -> usize {
    let mut at = 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    bytes.len()
}

/// `r"…"`, `r#"…"#` and so on; 0 for a raw identifier such as `r#type`.
fn raw_string_len(rest: &str) -> usize {
    let after_r = &rest[1..];
    let hashes = after_r.len() - after_r.trim_start_matches('#').len();
    let Some(body) = after_r[hashes..].strip_prefix('"') else {
        return 0;
    };
    let close = format!("\"{}", "#".repeat(hashes));
    match body.find(&close) {
        Some(end) => rest.len() - body.len() + end + close.len(),
        None => rest.len(),
    }
}

/// 0 for a lifetime or a loop label, which open with the same quote
/// but have no closing one after a single character.
fn char_literal_len(rest: &str) -> usize {
    let mut chars = rest.char_indices().skip(1);
    let Some((_, first)) = chars.next() else {
        return 0;
    };
    if first == '\\' {
        // The escaped character may itself be a quote.
        chars.next();
        return chars
            .find(|(_, c)| *c == '\'')
            .map_or(rest.len(), |(at, _)| at + 1);
    }
    match chars.next() {
        Some((at, '\'')) => at + 1,
        _ => 0,
    }
}
