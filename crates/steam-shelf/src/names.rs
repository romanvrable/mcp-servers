#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    Medium = 1,
    High = 2,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
        }
    }
}

const EDITION_PHRASES: &[&str] = &[
    "game of the year",
    "directors cut",
    "director s cut",
    "definitive",
    "remastered",
    "remaster",
    "ultimate",
    "complete",
    "deluxe",
    "goty",
    "gold",
    "standard",
    "collection",
    "bundle",
    "edition",
];

pub fn normalize(input: &str) -> String {
    let lower = input.to_lowercase().replace('&', " and ");
    let spaced: String = lower
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch.is_whitespace() {
                ch
            } else {
                ' '
            }
        })
        .collect();
    collapse_ws(&spaced)
}

pub fn tokens(input: &str) -> Vec<String> {
    strip_edition(&normalize(input))
        .split_whitespace()
        .filter(|token| !matches!(*token, "the" | "a" | "an"))
        .map(str::to_string)
        .collect()
}

pub fn compare(query: &str, candidate: &str) -> Option<Confidence> {
    let query_tokens = tokens(query);
    let candidate_tokens = tokens(candidate);
    if query_tokens.is_empty() || candidate_tokens.is_empty() {
        return None;
    }
    if query_tokens == candidate_tokens {
        return Some(Confidence::High);
    }
    let (short, long) = if query_tokens.len() <= candidate_tokens.len() {
        (&query_tokens, &candidate_tokens)
    } else {
        (&candidate_tokens, &query_tokens)
    };
    if long.starts_with(short) {
        let extra = &long[short.len()..];
        if extra.iter().any(|token| is_sequel(token)) {
            return None;
        }
        if short.len() >= 2 {
            return Some(Confidence::Medium);
        }
    }
    None
}

fn strip_edition(normalized: &str) -> String {
    let mut text = format!(" {normalized} ");
    for phrase in EDITION_PHRASES {
        let needle = format!(" {phrase} ");
        while text.contains(&needle) {
            text = text.replace(&needle, " ");
        }
    }
    collapse_ws(text.trim())
}

fn collapse_ws(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_sequel(token: &str) -> bool {
    matches!(
        token,
        "ii" | "iii"
            | "iv"
            | "v"
            | "vi"
            | "vii"
            | "viii"
            | "ix"
            | "x"
            | "2"
            | "3"
            | "4"
            | "5"
            | "6"
            | "7"
            | "8"
            | "9"
            | "10"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_match_ignores_case_and_punctuation() {
        assert_eq!(compare("Hades!", "hades"), Some(Confidence::High));
    }

    #[test]
    fn edition_suffix_is_high() {
        assert_eq!(
            compare("The Witcher 3", "The Witcher 3: GOTY Edition"),
            Some(Confidence::High)
        );
    }

    #[test]
    fn subtitle_is_medium() {
        assert_eq!(
            compare("The Witcher 3", "The Witcher 3: Wild Hunt"),
            Some(Confidence::Medium)
        );
    }

    #[test]
    fn sequel_is_not_a_match() {
        assert_eq!(compare("Hades", "Hades II"), None);
        assert_eq!(compare("Portal", "Portal 2"), None);
        assert_eq!(compare("Far Cry", "Far Cry 5"), None);
    }

    #[test]
    fn single_token_prefix_is_not_enough() {
        assert_eq!(compare("Halo", "Halo Infinite"), None);
    }

    #[test]
    fn leading_article_does_not_matter() {
        assert_eq!(
            compare("Elder Scrolls V Skyrim", "The Elder Scrolls V: Skyrim"),
            Some(Confidence::High)
        );
    }

    #[test]
    fn empty_query_does_not_match() {
        assert_eq!(compare("   ", "Hades"), None);
    }
}
