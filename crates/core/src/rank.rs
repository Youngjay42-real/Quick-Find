//! Filename and application-name scoring. Higher is better; `0` is not a match.

/// Score `folded_name` against `folded_query`. Both strings are already folded.
pub fn score_name(folded_name: &str, folded_query: &str) -> i64 {
    if folded_query.is_empty() {
        return 0;
    }
    let name_len = folded_name.chars().count() as i64;
    if folded_name == folded_query {
        return 10_000 - name_len;
    }
    if folded_name.starts_with(folded_query) {
        return 8_000 - name_len;
    }
    if let Some(idx) = boundary_index(folded_name, folded_query) {
        return 6_600 - idx as i64;
    }
    if let Some(idx) = folded_name.find(folded_query) {
        return 4_600 - idx as i64;
    }
    if folded_query.chars().count() >= 2 {
        if let Some(detail) = fuzzy_subsequence(folded_name, folded_query) {
            return (2_400 + detail).min(3_999);
        }
    }
    0
}

/// Leftmost subsequence score, or `None` when `needle` is not a subsequence.
///
/// The returned value is the detail bonus only (consecutive hits and word starts).
pub fn fuzzy_subsequence(hay: &str, needle: &str) -> Option<i64> {
    if needle.is_empty() {
        return None;
    }
    let hay: Vec<char> = hay.chars().collect();
    let needle: Vec<char> = needle.chars().collect();
    if needle.len() > hay.len() {
        return None;
    }
    let mut positions = Vec::with_capacity(needle.len());
    let mut start = 0usize;
    for &wanted in &needle {
        let mut found = None;
        for (offset, &ch) in hay.iter().enumerate().skip(start) {
            if ch == wanted {
                found = Some(offset);
                break;
            }
        }
        let pos = found?;
        positions.push(pos);
        start = pos + 1;
    }
    let mut score = 0i64;
    let mut prev: Option<usize> = None;
    for pos in positions {
        score += 8;
        if prev.is_some_and(|previous| pos == previous + 1) {
            score += 20;
        }
        let word_start = pos == 0 || !hay[pos - 1].is_alphanumeric();
        if word_start {
            score += 16;
        }
        prev = Some(pos);
    }
    Some(score)
}

/// Frecency boost added on top of a name score.
pub fn usage_boost(use_count: i64, last_used_unix: i64, now: i64) -> i64 {
    let count = use_count.clamp(0, 20) * 30;
    if last_used_unix <= 0 {
        return count;
    }
    let age = now.saturating_sub(last_used_unix);
    let recency = if age < 3_600 {
        200
    } else if age < 86_400 {
        100
    } else if age < 7 * 86_400 {
        40
    } else {
        0
    };
    count + recency
}

fn boundary_index(hay: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let mut from = 0usize;
    while from < hay.len() {
        let rel = hay[from..].find(needle)?;
        let idx = from + rel;
        let boundary = idx == 0
            || hay[..idx]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_alphanumeric());
        if boundary {
            return Some(idx);
        }
        let step = hay[idx..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
        from = idx + step;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_prefix_boundary_and_substring_order() {
        assert_eq!(score_name("ab", "ab"), 10_000 - 2);
        assert_eq!(score_name("abc", "ab"), 8_000 - 3);
        assert_eq!(score_name("a-bc", "bc"), 6_600 - 2);
        assert_eq!(score_name("xxab", "ab"), 4_600 - 2);
        assert!(score_name("ab", "ab") > score_name("abc", "ab"));
        assert!(score_name("abc", "ab") > score_name("a-bc", "bc"));
        assert!(score_name("a-bc", "bc") > score_name("xxab", "ab"));
    }

    #[test]
    fn empty_and_miss_score_zero() {
        assert_eq!(score_name("firefox", ""), 0);
        assert_eq!(score_name("ab", "z"), 0);
        assert_eq!(score_name("", "a"), 0);
    }

    #[test]
    fn fuzzy_is_below_substring_band() {
        assert!(fuzzy_subsequence("abcd", "ac").is_some());
        assert!(fuzzy_subsequence("abc", "z").is_none());
        assert!(fuzzy_subsequence("ab", "abcd").is_none());
        let score = score_name("firefox", "ffx");
        assert!(score >= 2_400, "{score}");
        assert!(score < 4_000, "{score}");
        assert_eq!(score_name("abc", "z"), 0);
    }

    #[test]
    fn usage_boost_caps_count_and_tiers_recency() {
        let now = 1_700_000_000i64;
        assert_eq!(usage_boost(0, now, now), 200);
        assert_eq!(usage_boost(2, now, now), 60 + 200);
        assert_eq!(usage_boost(25, now - 10, now), 600 + 200);
        assert_eq!(usage_boost(1, now - 3_600, now), 30 + 100);
        assert_eq!(usage_boost(1, now - 86_400, now), 30 + 40);
        assert_eq!(usage_boost(1, now - 7 * 86_400, now), 30);
        assert_eq!(usage_boost(1, 0, now), 30);
        assert_eq!(usage_boost(-4, now, now), 200);
    }
}
