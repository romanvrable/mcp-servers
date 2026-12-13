pub use mcp_common::text::truncate;

/// Remove a secret from text that might be logged or returned to a model.
pub fn scrub(secret: &str, text: &str) -> String {
    if secret.len() < 8 {
        return text.to_string();
    }
    text.replace(secret, "[redacted]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_a_long_secret() {
        let secret = "0123456789abcdef";
        assert_eq!(
            scrub(secret, &format!("failed with {secret} in body")),
            "failed with [redacted] in body"
        );
    }

    #[test]
    fn leaves_short_values_alone() {
        assert_eq!(scrub("short", "short circuit"), "short circuit");
    }
}
