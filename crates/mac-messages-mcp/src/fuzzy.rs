use std::collections::BTreeSet;

/// Remove emojis and punctuation (keeping Unicode alphanumerics, spaces, `'`, `-`)
/// and collapse consecutive whitespace.
pub fn clean_name(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    let mut last_was_space = true;
    for ch in name.chars() {
        if is_emoji_or_symbol(ch) {
            continue;
        }
        if ch.is_alphanumeric() || ch == '\'' || ch == '-' || ch == '_' {
            cleaned.push(ch);
            last_was_space = false;
        } else if ch.is_whitespace() && !last_was_space {
            cleaned.push(' ');
            last_was_space = true;
        }
    }
    cleaned.trim().to_string()
}

fn is_emoji_or_symbol(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x200D
            | 0x24C2
            | 0x2600..=0x27BF
            | 0xFE0E..=0xFE0F
            | 0x1F1E6..=0x1F251
            | 0x1F300..=0x1FAFF
    )
}

/// Gestalt pattern-matching ratio equivalent to Python's `difflib.SequenceMatcher.ratio()`.
pub fn sequence_ratio(a: &str, b: &str) -> f64 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    sequence_ratio_chars(&a_chars, &b_chars)
}

fn sequence_ratio_chars(a: &[char], b: &[char]) -> f64 {
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let matches = count_matching_chars(a, b);
    (2.0 * matches as f64) / (total as f64)
}

fn count_matching_chars(a: &[char], b: &[char]) -> usize {
    let mut stack = vec![(0usize, a.len(), 0usize, b.len())];
    let mut total = 0usize;

    while let Some((alo, ahi, blo, bhi)) = stack.pop() {
        let Some((best_i, best_j, best_size)) = longest_common_block(a, alo, ahi, b, blo, bhi)
        else {
            continue;
        };
        total += best_size;
        if alo < best_i && blo < best_j {
            stack.push((alo, best_i, blo, best_j));
        }
        if best_i + best_size < ahi && best_j + best_size < bhi {
            stack.push((best_i + best_size, ahi, best_j + best_size, bhi));
        }
    }
    total
}

fn longest_common_block(
    a: &[char],
    alo: usize,
    ahi: usize,
    b: &[char],
    blo: usize,
    bhi: usize,
) -> Option<(usize, usize, usize)> {
    let mut best_i = alo;
    let mut best_j = blo;
    let mut best_size = 0usize;
    let mut prev = vec![0usize; bhi - blo + 1];
    let mut curr = vec![0usize; bhi - blo + 1];

    for (di, &ac) in a[alo..ahi].iter().enumerate() {
        let i = alo + di;
        curr.fill(0);
        for (dj, &bc) in b[blo..bhi].iter().enumerate() {
            if ac == bc {
                let len = prev[dj] + 1;
                curr[dj + 1] = len;
                if len > best_size {
                    best_size = len;
                    best_i = i + 1 - len;
                    best_j = blo + dj + 1 - len;
                }
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    if best_size == 0 {
        None
    } else {
        Some((best_i, best_j, best_size))
    }
}

/// Best sliding-window partial ratio of the shorter slice inside the longer slice.
fn partial_ratio_chars(a: &[char], b: &[char]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (shorter, longer) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let win = shorter.len();
    if win == longer.len() {
        return sequence_ratio_chars(shorter, longer);
    }
    // Fast exact substring check.
    if longer.windows(win).any(|w| w == shorter) {
        return 1.0;
    }
    let mut best = 0.0f64;
    for w in longer.windows(win) {
        let score = sequence_ratio_chars(shorter, w);
        if score > best {
            best = score;
            if best >= 0.999 {
                break;
            }
        }
    }
    best
}

fn sorted_tokens(s: &str) -> String {
    let mut toks: Vec<&str> = s.split_whitespace().collect();
    toks.sort_unstable();
    toks.join(" ")
}

fn token_set_strings(a: &str, b: &str) -> (String, String, String) {
    let set_a: BTreeSet<&str> = a.split_whitespace().collect();
    let set_b: BTreeSet<&str> = b.split_whitespace().collect();
    let inter: Vec<&str> = set_a.intersection(&set_b).copied().collect();
    let diff_a: Vec<&str> = set_a.difference(&set_b).copied().collect();
    let diff_b: Vec<&str> = set_b.difference(&set_a).copied().collect();

    let t0 = inter.join(" ");
    let mut t1_parts = inter.clone();
    t1_parts.extend(diff_a);
    let mut t2_parts = inter;
    t2_parts.extend(diff_b);
    (t0, t1_parts.join(" "), t2_parts.join(" "))
}

/// Weighted fuzzy ratio (`0.0..=1.0`) modeled after `thefuzz.fuzz.WRatio`.
pub fn wratio(query: &str, candidate: &str) -> f64 {
    let q = clean_name(query).to_lowercase();
    let c = clean_name(candidate).to_lowercase();
    if q.is_empty() || c.is_empty() {
        return 0.0;
    }
    if q == c {
        return 1.0;
    }

    let q_chars: Vec<char> = q.chars().collect();
    let c_chars: Vec<char> = c.chars().collect();
    let base = sequence_ratio_chars(&q_chars, &c_chars);

    let max_len = q_chars.len().max(c_chars.len()) as f64;
    let min_len = q_chars.len().min(c_chars.len()) as f64;
    let len_ratio = max_len / min_len.max(1.0);

    let try_partial = len_ratio >= 1.5;
    let partial_scale = if len_ratio > 8.0 { 0.6 } else { 0.9 };
    let unbase_scale = 0.95;

    let mut best = base;

    let q_sorted = sorted_tokens(&q);
    let c_sorted = sorted_tokens(&c);
    let (t0, t1, t2) = token_set_strings(&q, &c);

    if try_partial {
        let partial = partial_ratio_chars(&q_chars, &c_chars) * partial_scale;
        let ptsor = partial_ratio_chars(
            &q_sorted.chars().collect::<Vec<_>>(),
            &c_sorted.chars().collect::<Vec<_>>(),
        ) * unbase_scale
            * partial_scale;

        let t0c: Vec<char> = t0.chars().collect();
        let t1c: Vec<char> = t1.chars().collect();
        let t2c: Vec<char> = t2.chars().collect();
        let ptser = [
            partial_ratio_chars(&t0c, &t1c),
            partial_ratio_chars(&t0c, &t2c),
            partial_ratio_chars(&t1c, &t2c),
        ]
        .into_iter()
        .fold(0.0f64, f64::max)
            * unbase_scale
            * partial_scale;

        best = best.max(partial).max(ptsor).max(ptser);
    } else {
        let tsor = sequence_ratio(&q_sorted, &c_sorted) * unbase_scale;
        let tser = [
            sequence_ratio(&t0, &t1),
            sequence_ratio(&t0, &t2),
            sequence_ratio(&t1, &t2),
        ]
        .into_iter()
        .fold(0.0f64, f64::max)
            * unbase_scale;
        best = best.max(tsor).max(tser);
    }

    best.clamp(0.0, 1.0)
}

/// Token-based fuzzy contact matcher matching the Python `mac_messages_mcp` scoring rules.
pub fn fuzzy_match_contacts<T: Clone>(
    query: &str,
    candidates: &[(String, T)],
    threshold: f64,
) -> Vec<(String, T, f64)> {
    let query = clean_name(query).to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let query_chars = query.chars().count();

    let mut results = Vec::new();
    for (name, value) in candidates {
        let clean_candidate = clean_name(name).to_lowercase();
        if query == clean_candidate {
            results.push((name.clone(), value.clone(), 1.0));
            continue;
        }

        let mut best_score = 0.0f64;
        for token in clean_candidate.split_whitespace() {
            let token_score = if query == token {
                0.95
            } else if token.starts_with(&query) {
                let token_chars = token.chars().count().max(1);
                0.85 * (query_chars as f64 / token_chars as f64)
            } else if query.starts_with(token) {
                let token_chars = token.chars().count();
                0.80 * (token_chars as f64 / query_chars.max(1) as f64)
            } else {
                sequence_ratio(&query, token)
            };
            best_score = best_score.max(token_score);
        }

        if query.contains(' ') || best_score < threshold {
            best_score = best_score.max(sequence_ratio(&query, &clean_candidate));
        }

        if best_score >= threshold {
            results.push((name.clone(), value.clone(), best_score));
        }
    }

    results.sort_by(|a, b| b.2.total_cmp(&a.2));
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_name_strips_emojis_and_normalizes_whitespace() {
        assert_eq!(clean_name("Alex 🚀  Smith!"), "Alex Smith");
        assert_eq!(clean_name("O'Brien-Jones"), "O'Brien-Jones");
    }

    #[test]
    fn fuzzy_match_contacts_scores_exact_token_prefix_and_full() {
        let candidates = vec![
            ("Alex Rivera".to_string(), "15551112222".to_string()),
            ("Alexis Stone".to_string(), "15553334444".to_string()),
            ("Jordan Lee".to_string(), "15559990000".to_string()),
        ];

        let exact = fuzzy_match_contacts("Alex Rivera", &candidates, 0.6);
        assert_eq!(exact[0].0, "Alex Rivera");
        assert!((exact[0].2 - 1.0).abs() < 1e-6);

        let first = fuzzy_match_contacts("alex", &candidates, 0.6);
        assert_eq!(first[0].0, "Alex Rivera");
        assert!((first[0].2 - 0.95).abs() < 1e-6);
    }

    #[test]
    fn wratio_finds_substring_and_typo_matches() {
        let hit = wratio("coffee", "Want to grab coffee tomorrow at 10?");
        assert!(hit >= 0.85, "expected high score, got {hit}");

        let typo = wratio("cofee", "Want to grab coffee tomorrow?");
        assert!(typo >= 0.6, "expected typo match, got {typo}");

        let miss = wratio("submarine", "See you at lunch");
        assert!(miss < 0.6, "expected miss, got {miss}");
    }
}
