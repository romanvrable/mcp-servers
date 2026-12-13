use std::time::Duration;

use url::form_urlencoded;

const ALLOWED_PREFIXES: &[&str] = &[
    "maps://",
    "https://maps.apple.com/",
    "http://maps.apple.com/",
];

const MAX_URL_LEN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionsMode {
    Driving,
    Walking,
    Transit,
}

impl DirectionsMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw {
            None | Some("driving") => Ok(Self::Driving),
            Some("walking") => Ok(Self::Walking),
            Some("transit") => Ok(Self::Transit),
            Some(other) => Err(format!(
                "invalid directions mode '{other}': expected one of driving, walking, transit"
            )),
        }
    }

    fn dirflg(self) -> &'static str {
        match self {
            Self::Driving => "d",
            Self::Walking => "w",
            Self::Transit => "r",
        }
    }
}

pub fn assert_safe_maps_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return Err(format!("URL must be non-empty and <= {MAX_URL_LEN} chars"));
    }
    if !ALLOWED_PREFIXES
        .iter()
        .any(|prefix| url.starts_with(prefix))
    {
        return Err(format!(
            "URL must start with one of: {}",
            ALLOWED_PREFIXES.join(", ")
        ));
    }
    Ok(())
}

pub async fn open_maps_url(url: &str) -> Result<String, String> {
    assert_safe_maps_url(url)?;

    #[cfg(target_os = "macos")]
    {
        let child = tokio::process::Command::new("/usr/bin/open")
            .args(["-a", "Maps", url])
            .output();
        let output = tokio::time::timeout(Duration::from_secs(5), child)
            .await
            .map_err(|_| "Timed out launching Maps.app".to_string())?
            .map_err(|err| format!("Failed to invoke /usr/bin/open: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "Maps.app open failed ({}): {}",
                output.status,
                stderr.trim()
            ));
        }
        Ok(url.to_string())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = Duration::from_secs(5);
        Err(format!(
            "Opening Maps.app requires macOS (validated URL: {url})"
        ))
    }
}

fn build_apple_maps_url(params: &[(&str, &str)]) -> String {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        serializer.append_pair(k, v);
    }
    format!("https://maps.apple.com/?{}", serializer.finish())
}

pub fn url_for_search(query: &str) -> String {
    build_apple_maps_url(&[("q", query)])
}

pub fn url_for_address(address: &str) -> String {
    build_apple_maps_url(&[("address", address)])
}

pub fn url_for_pin(lat: f64, lon: f64, label: Option<&str>) -> String {
    let ll = format!("{lat},{lon}");
    match label.filter(|s| !s.is_empty()) {
        Some(q) => build_apple_maps_url(&[("ll", &ll), ("q", q)]),
        None => build_apple_maps_url(&[("ll", &ll)]),
    }
}

pub fn url_for_directions(from: &str, to: &str, mode: DirectionsMode) -> String {
    build_apple_maps_url(&[("saddr", from), ("daddr", to), ("dirflg", mode.dirflg())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use url::Url;

    fn parse_params(raw: &str) -> HashMap<String, String> {
        Url::parse(raw)
            .expect("valid URL")
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn url_for_search_encodes_query_and_ampersand() {
        let u = url_for_search("Café Sperl, Wien");
        assert!(u.starts_with("https://maps.apple.com/?"));
        assert!(u.contains("q=Caf%C3%A9+Sperl%2C+Wien"), "got {u}");

        let rd = url_for_search("R&D office");
        assert!(rd.contains("q=R%26D+office"), "unexpected URL: {rd}");
        let params = parse_params(&rd);
        assert_eq!(params.get("q").map(String::as_str), Some("R&D office"));
        assert_eq!(params.len(), 1);
    }

    #[test]
    fn url_for_address_encodes_address() {
        let u = url_for_address("1 Apple Park Way, Cupertino, CA");
        assert!(
            u.contains("address=1+Apple+Park+Way%2C+Cupertino%2C+CA"),
            "got {u}"
        );
    }

    #[test]
    fn url_for_pin_builds_ll_and_optional_label() {
        assert_eq!(
            url_for_pin(48.2082, 16.3738, None),
            "https://maps.apple.com/?ll=48.2082%2C16.3738"
        );
        let labelled = url_for_pin(48.2082, 16.3738, Some("Stephansdom"));
        assert!(labelled.contains("ll=48.2082%2C16.3738"));
        assert!(labelled.contains("q=Stephansdom"));
    }

    #[test]
    fn url_for_directions_uses_dirflg_and_encodes_reserved_chars() {
        assert!(url_for_directions("A", "B", DirectionsMode::Driving).contains("dirflg=d"));
        assert!(url_for_directions("A", "B", DirectionsMode::Walking).contains("dirflg=w"));
        assert!(url_for_directions("A", "B", DirectionsMode::Transit).contains("dirflg=r"));

        let u = url_for_directions(
            "Stephansplatz 1, 1010 Wien",
            "Café Sperl, Wien",
            DirectionsMode::Driving,
        );
        let params = parse_params(&u);
        assert_eq!(
            params.get("saddr").map(String::as_str),
            Some("Stephansplatz 1, 1010 Wien")
        );
        assert_eq!(
            params.get("daddr").map(String::as_str),
            Some("Café Sperl, Wien")
        );
        assert_eq!(params.get("dirflg").map(String::as_str), Some("d"));
    }

    #[test]
    fn allowlist_accepts_maps_urls_and_rejects_others() {
        assert!(assert_safe_maps_url("maps://?q=Vienna").is_ok());
        assert!(assert_safe_maps_url("https://maps.apple.com/?q=Vienna").is_ok());
        assert!(assert_safe_maps_url("http://maps.apple.com/?q=Vienna").is_ok());

        assert!(assert_safe_maps_url("file:///etc/passwd").is_err());
        assert!(assert_safe_maps_url("javascript:alert(1)").is_err());
        assert!(assert_safe_maps_url("https://evil.example/?q=Vienna").is_err());
        assert!(assert_safe_maps_url("").is_err());
        let too_long = format!("https://maps.apple.com/?q={}", "a".repeat(4100));
        assert!(assert_safe_maps_url(&too_long).is_err());
    }
}
