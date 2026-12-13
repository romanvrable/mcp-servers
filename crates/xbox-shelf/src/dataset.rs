use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FIXED_DISCLAIMER: &str = "Not an official Microsoft confirmation. Xbox Disc-to-Digital eligibility varies by publisher opt-in, disc edition, and region, works only with supported Xbox One and Xbox Series X discs, and requires keeping the qualifying disc.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dataset {
    pub source: String,
    pub retrieved: String,
    #[serde(default)]
    pub disclaimer: String,
    pub titles: Vec<DatasetTitle>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetTitle {
    pub name: String,
    /// Optional verdict: converts (default), does_not_convert, edition_dependent, unconfirmed.
    #[serde(default = "default_verdict")]
    pub verdict: String,
    #[serde(default)]
    pub play_anywhere: Option<bool>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_verdict() -> String {
    "converts".to_string()
}

impl DatasetTitle {
    pub fn normalized_verdict(&self) -> &'static str {
        match self.verdict.trim().to_ascii_lowercase().as_str() {
            "" | "converts" | "listed" | "eligible" | "yes" | "true" => "converts",
            "does_not_convert" | "not_eligible" | "ineligible" | "no" | "false" => {
                "does_not_convert"
            }
            "edition_dependent" | "partial" | "varies" => "edition_dependent",
            "unconfirmed" | "unknown" | "pending" => "unconfirmed",
            _ => "unconfirmed",
        }
    }
}

impl Dataset {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| format!("Xbox dataset not readable at {}: {err}", path.display()))?;
        let dataset: Dataset = serde_json::from_str(&text).map_err(|err| {
            format!(
                "Xbox dataset at {} is not valid JSON: {err}",
                path.display()
            )
        })?;
        dataset.validate(path)?;
        Ok(dataset)
    }

    fn validate(&self, path: &Path) -> Result<(), String> {
        if self.source.trim().is_empty() {
            return Err(format!(
                "Xbox dataset at {} is missing source",
                path.display()
            ));
        }
        if self.retrieved.trim().is_empty() {
            return Err(format!(
                "Xbox dataset at {} is missing retrieved",
                path.display()
            ));
        }
        for (index, title) in self.titles.iter().enumerate() {
            if title.name.trim().is_empty() {
                return Err(format!(
                    "Xbox dataset at {} has an empty title at index {index}",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    pub fn disclaimer(&self) -> String {
        let custom = self.disclaimer.trim();
        if custom.is_empty() {
            FIXED_DISCLAIMER.to_string()
        } else if custom.contains("Not an official Microsoft") {
            custom.to_string()
        } else {
            format!("{custom} {FIXED_DISCLAIMER}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn normalizes_verdicts_and_validates() {
        let dir = std::env::temp_dir().join(format!("xbox-shelf-ds-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("ok.json");
        fs::write(
            &path,
            r#"{
              "source": "user-supplied",
              "retrieved": "2026-11-21",
              "titles": [
                {"name": "Alan Wake 2"},
                {"name": "Armored Core VI: Fires of Rubicon", "verdict": "does_not_convert"}
              ]
            }"#,
        )
        .unwrap();
        let ds = Dataset::load(&path).unwrap();
        assert_eq!(ds.titles[0].normalized_verdict(), "converts");
        assert_eq!(ds.titles[1].normalized_verdict(), "does_not_convert");
        assert!(ds.disclaimer().contains("Not an official Microsoft"));
        let _ = fs::remove_dir_all(&dir);
    }
}
