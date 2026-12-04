use std::time::Duration;

use crate::ops::runtime::RuntimeCatalogOption;
use crate::runtime_status::models::{option, ModelCatalog, Query, Reason};
use crate::shell_path::LoginShellEnv;

pub(crate) fn query(executable: &str, env: &LoginShellEnv) -> Result<ModelCatalog, Reason> {
    let output = crate::runtime_status::models::run(Query {
        executable,
        args: &["models", "list", "--format", "json"],
        stdin: None,
        env,
        timeout: Duration::from_secs(15),
    })?;
    parse(&output)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn parse(bytes: &[u8]) -> Result<ModelCatalog, Reason> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| Reason::InvalidOutput)?;
    let families = value
        .get("families")
        .and_then(serde_json::Value::as_array)
        .ok_or(Reason::InvalidOutput)?;
    let mut models: Vec<RuntimeCatalogOption> = Vec::new();
    for family in families {
        let slug = family.get("slug").and_then(serde_json::Value::as_str);
        let label = family
            .get("family_label")
            .and_then(serde_json::Value::as_str);
        let (Some(slug), Some(label)) = (slug, label) else {
            return Err(Reason::InvalidOutput);
        };
        if !valid_id(slug) || label.trim().is_empty() || models.iter().any(|m| m.value == slug) {
            return Err(Reason::InvalidOutput);
        }
        let variants = family
            .get("variants")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        let description = match variants {
            0 => None,
            1 => Some("1 variant".to_string()),
            count => Some(format!("{count} variants")),
        };
        let mut model = option(slug.to_string(), label.to_string(), description);
        model.supported_efforts = Some(Vec::new());
        models.push(model);
    }
    if models.is_empty() {
        return Err(Reason::EmptyCatalog);
    }
    Ok(ModelCatalog {
        models,
        default_model: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_documented_json_families_without_a_fixed_model_list() {
        let output = br#"{
          "families": [
            {"family_label":"SWE-2","slug":"swe-2","aliases":["swe"],"variants":[{"model_uid":"swe-2-high","label":"SWE-2 High"},{"model_uid":"swe-2-medium","label":"SWE-2 Medium"}]},
            {"family_label":"Future Model","slug":"future-model","variants":[{"model_uid":"future-model"}]}
          ]
        }"#;
        let catalog = parse(output).unwrap();
        assert_eq!(
            catalog
                .models
                .iter()
                .map(|m| m.value.as_str())
                .collect::<Vec<_>>(),
            ["swe-2", "future-model"]
        );
        assert_eq!(catalog.models[0].label, "SWE-2");
        assert_eq!(catalog.models[0].description.as_deref(), Some("2 variants"));
        assert!(catalog.default_model.is_none());
    }

    #[test]
    fn rejects_invalid_empty_or_unusable_output() {
        assert_eq!(
            parse(b"authentication required"),
            Err(Reason::InvalidOutput)
        );
        assert_eq!(parse(br#"{"families":[]}"#), Err(Reason::EmptyCatalog));
        assert_eq!(
            parse(br#"{"families":[{"family_label":"Bad","slug":"white space"}]}"#),
            Err(Reason::InvalidOutput)
        );
        assert_eq!(
            parse(br#"{"families":[{"slug":"no-label"}]}"#),
            Err(Reason::InvalidOutput)
        );
        assert_eq!(
            parse(br#"{"families":[{"family_label":"One","slug":"same"},{"family_label":"Two","slug":"same"}]}"#),
            Err(Reason::InvalidOutput)
        );
        assert_eq!(parse(&[0xff]), Err(Reason::InvalidOutput));
    }
}
