use std::collections::HashSet;
use std::time::Duration;

use super::{helpers::config_home, ModelDiscoverySource};
use crate::runtime_status::models::{option, run, ModelCatalog, Query, Reason};
use crate::shell_path::LoginShellEnv;

pub(super) static DISCOVERY: ModelDiscoverySource = ModelDiscoverySource {
    order: 7,
    method: "models --json --no-extensions",
    query,
    config_home: || config_home(None, ".omp/agent"),
};

fn query(executable: &str, env: &LoginShellEnv) -> Result<ModelCatalog, Reason> {
    // Background refresh must not load the user's extensions.
    let output = run(Query {
        executable,
        args: &["models", "--json", "--no-extensions"],
        stdin: None,
        env,
        timeout: Duration::from_secs(15),
    })?;
    parse(&output)
}

fn parse(bytes: &[u8]) -> Result<ModelCatalog, Reason> {
    let output: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| Reason::InvalidOutput)?;
    let rows = output["models"].as_array().ok_or(Reason::InvalidOutput)?;
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for row in rows {
        if !row["kind"].is_null() && row["kind"] != "chat" {
            continue;
        }
        // Pass the CLI's exact selector back to --model. The same model ID
        // can be available from multiple providers.
        let Some(selector) = row["selector"].as_str().map(str::trim) else {
            continue;
        };
        if selector.is_empty()
            || selector.starts_with('-')
            || selector.contains(char::is_control)
            || !seen.insert(selector)
        {
            continue;
        }
        models.push(option(selector.into(), selector.into(), None));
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
    use runner_core::runtime::Runtime;

    #[test]
    fn omp_selectors_round_trip_without_merging_providers() {
        let catalog = parse(
            br#"{"models":[
            {"provider":"a","kind":"chat","id":"x","selector":"a/x"},
            {"selector":"b/x","id":"x","name":"Display only"},
            {"selector":"a/x"}, {"kind":"embedding","selector":"a/embed"},
            null, {"selector":" "}, {"selector":"--help"}, {"selector":"bad\nid"}
        ]}"#,
        )
        .unwrap();
        assert_eq!(catalog.default_model, None);
        let adapter = crate::runtimes::adapter(Runtime::Omp);
        assert_eq!(adapter.model_discovery().unwrap().method, DISCOVERY.method);
        assert_eq!(catalog.models.len(), 2);
        for (model, expected) in catalog.models.iter().zip(["a/x", "b/x"]) {
            assert_eq!(model.value, expected);
            assert_eq!(model.label, expected);
            assert_eq!(
                adapter.model_effort_args(Some(&model.value), None),
                ["--model", expected]
            );
        }
    }

    #[test]
    fn omp_rejects_malformed_and_empty_catalogs() {
        for bad in ["not JSON", "{}", r#"{"models":false}"#] {
            assert_eq!(parse(bad.as_bytes()), Err(Reason::InvalidOutput));
        }
        for empty in [r#"{"models":[]}"#, r#"{"models":[{"selector":42}]}"#] {
            assert_eq!(parse(empty.as_bytes()), Err(Reason::EmptyCatalog));
        }
    }

    #[test]
    fn omp_is_in_both_discovery_lists() {
        assert_eq!(
            crate::runtime_status::models::discovery_runtimes(),
            runner_core::protocol::runtime_metadata::model_discovery_runtimes()
        );
    }

    #[test]
    #[ignore = "requires an installed omp with at least one configured model"]
    fn omp_live_model_catalog() {
        let adapter = crate::runtimes::adapter(Runtime::Omp);
        let source = adapter.model_discovery().unwrap();
        let command = std::env::var("RUNNER_OMP_BIN").unwrap_or_else(|_| "omp".into());
        let catalog = (source.query)(&command, &LoginShellEnv::default()).unwrap();
        assert!(!catalog.models.is_empty());
        eprintln!("Discovered {} chat models", catalog.models.len());
        for model in catalog.models {
            assert_eq!(
                adapter.model_effort_args(Some(&model.value), None),
                ["--model", model.value.as_str()]
            );
        }
    }
}
