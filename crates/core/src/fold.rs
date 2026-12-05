//! Case- and accent-insensitive folding for file and application names.

use unicode_normalization::UnicodeNormalization;

/// NFKD, drop combining marks, then lowercase.
pub fn fold_name(input: &str) -> String {
    let stripped: String = input
        .nfkd()
        .filter(|ch| !is_combining_mark(*ch))
        .collect();
    stripped.to_lowercase()
}

/// Escape `\`, `%`, and `_` for a SQLite `LIKE ... ESCAPE '\'` pattern.
pub fn like_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch == '\\' || ch == '%' || ch == '_' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_and_strips_marks() {
        assert_eq!(fold_name("Firefox"), "firefox");
        assert_eq!(fold_name("Éclair"), "eclair");
        assert_eq!(fold_name("A\u{0301}"), "a");
        assert_eq!(fold_name(""), "");
    }

    #[test]
    fn like_escape_covers_wildcards() {
        assert_eq!(like_escape(r"100%_a\b"), r"100\%\_a\\b");
        assert_eq!(like_escape("plain"), "plain");
    }
}
