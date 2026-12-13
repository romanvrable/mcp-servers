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
    "next gen",
    "penultimate",
    "definitive",
    "remastered",
    "remaster",
    "ultimate",
    "complete",
    "enhanced",
    "premium",
    "deluxe",
    "goty",
    "gold",
    "standard",
    "collection",
    "bundle",
    "edition",
    "pack",
];

pub fn normalize(input: &str) -> String {
    let lower = input
        .to_lowercase()
        .replace('&', " and ")
        .replace(['™', '®', '©'], " ");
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
        if extra.len() > 4
            || extra
                .iter()
                .any(|token| is_sequel(token) || is_addon_noise(token))
        {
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

fn is_addon_noise(token: &str) -> bool {
    matches!(
        token,
        "dlc"
            | "soundtrack"
            | "ost"
            | "artbook"
            | "goodies"
            | "wallpaper"
            | "wallpapers"
            | "redkit"
            | "modkit"
            | "sdk"
            | "editor"
            | "bonus"
            | "costume"
            | "skin"
            | "skins"
            | "customization"
            | "expansion"
            | "season"
            | "pass"
            | "upgrade"
            | "demo"
            | "trial"
            | "prologue"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_editions_packs_and_trademarks() {
        assert_eq!(
            compare(
                "The Witcher 3: Wild Hunt",
                "The Witcher 3: Wild Hunt — Remastered"
            ),
            Some(Confidence::High)
        );
        assert_eq!(
            compare(
                "The Elder Scrolls III: Morrowind",
                "The Elder Scrolls III: Morrowind GOTY Edition"
            ),
            Some(Confidence::High)
        );
        assert_eq!(
            compare(
                "Heroes of Might and Magic 3",
                "Heroes of Might and Magic® 3: Complete"
            ),
            Some(Confidence::High)
        );
        assert_eq!(
            compare("BioShock Infinite", "BioShock Infinite Complete Pack"),
            Some(Confidence::High)
        );
        assert_eq!(
            compare("Cyberpunk 2077", "Cyberpunk 2077: Ultimate Edition"),
            Some(Confidence::High)
        );
    }

    #[test]
    fn subtitle_is_medium_and_sequel_or_dlc_is_rejected() {
        assert_eq!(
            compare("The Witcher 3", "The Witcher 3: Wild Hunt — Remastered"),
            Some(Confidence::Medium)
        );
        assert_eq!(
            compare("Disco Elysium", "Disco Elysium - The Final Cut"),
            Some(Confidence::Medium)
        );
        assert_eq!(compare("Alan Wake", "Alan Wake 2"), None);
        assert_eq!(compare("Hades", "Hades II"), None);
        assert_eq!(compare("The Witcher 3", "The Witcher 3 REDkit"), None);
        assert_eq!(
            compare("Cyberpunk 2077", "Cyberpunk 2077: Bonus Pack"),
            None
        );
        assert_eq!(
            compare(
                "Disney Epic Mickey: Rebrushed",
                "Disney Epic Mickey: Rebrushed - Costume Pack"
            ),
            None
        );
    }
}
