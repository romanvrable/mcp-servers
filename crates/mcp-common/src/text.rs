/// Truncate text to at most `max` Unicode scalar values, appending an ellipsis when trimmed.
pub fn truncate(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_within_character_limit() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("short", 0), "");
        let long = "a".repeat(650);
        let cut = truncate(&long, 600);
        assert_eq!(cut.chars().count(), 600);
        assert!(cut.ends_with('…'));
    }
}
