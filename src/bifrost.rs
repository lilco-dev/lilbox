//! Seed pi's provider config from a bifrost gateway so boxes start
//! authenticated with no per-box `/login`: one shared virtual key routes both
//! models (OpenAI-compatible `/v1`) and MCP servers (`/mcp`).
//!
//! Config lives in `<config_dir>/bifrost.env` (KEY=VALUE lines, mode 600):
//!
//! ```sh
//! BIFROST_URL=https://bifrost.example.com
//! BIFROST_VK=sk-bf-...
//! ```
//!
//! Seeding runs before every guest exec/attach and rewrites `models.json` and
//! `mcp.json` (so key rotation propagates on the next attach), but writes
//! `settings.json` only when absent — an in-box `/model` choice must survive.

use std::path::Path;
use std::time::Duration;

use microsandbox::Sandbox;

const GUEST_PI_DIR: &str = "/root/.pi/agent";

pub(crate) struct BifrostConfig {
    pub(crate) url: String,
    pub(crate) vk: String,
}

/// Load `<config_dir>/bifrost.env`. `None` when the file is absent (feature
/// off) or malformed (warned — a broken file must not break box attach).
pub(crate) fn load(config_dir: &Path) -> Option<BifrostConfig> {
    let path = config_dir.join("bifrost.env");
    let raw = std::fs::read_to_string(&path).ok()?;
    match parse_env(&raw) {
        Some(config) => Some(config),
        None => {
            eprintln!(
                "warning: {} is missing BIFROST_URL or BIFROST_VK; skipping pi config seeding",
                path.display()
            );
            None
        }
    }
}

fn parse_env(raw: &str) -> Option<BifrostConfig> {
    let mut url = None;
    let mut vk = None;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        match key.trim() {
            "BIFROST_URL" => url = Some(value.trim().trim_end_matches('/').to_owned()),
            "BIFROST_VK" => vk = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    match (url, vk) {
        (Some(url), Some(vk)) if !url.is_empty() && !vk.is_empty() => {
            Some(BifrostConfig { url, vk })
        }
        _ => None,
    }
}

/// Model IDs from an OpenAI `/v1/models` response.
fn parse_model_ids(body: &str) -> Result<Vec<String>, serde_json::Error> {
    let parsed: serde_json::Value = serde_json::from_str(body)?;
    Ok(parsed["data"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .filter_map(|m| m["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

/// pi `models.json`: bifrost as an openai-completions provider with the VK.
fn models_json(config: &BifrostConfig, models: &[String]) -> String {
    let entries: Vec<serde_json::Value> = models
        .iter()
        .map(|id| serde_json::json!({ "id": id }))
        .collect();
    serde_json::json!({
        "providers": {
            "bifrost": {
                "baseUrl": format!("{}/v1", config.url),
                "api": "openai-completions",
                "apiKey": config.vk,
                "models": entries,
            }
        }
    })
    .to_string()
}

/// pi `mcp.json`: bifrost's MCP gateway as one HTTP server.
fn mcp_json(config: &BifrostConfig) -> String {
    serde_json::json!({
        "mcpServers": {
            "bifrost": {
                "url": format!("{}/mcp", config.url),
                "headers": { "Authorization": format!("Bearer {}", config.vk) },
                "description": "MCP servers routed through the bifrost gateway",
            }
        }
    })
    .to_string()
}

/// pi `settings.json`: start on a bifrost model so a fresh box needs no /model
/// or /login. Prefer a coding-tuned ID when the VK exposes one.
fn settings_json(models: &[String]) -> Option<String> {
    let default = models
        .iter()
        .find(|id| id.contains("coding"))
        .or_else(|| models.first())?;
    Some(
        serde_json::json!({
            "defaultProvider": "bifrost",
            "defaultModel": default,
        })
        .to_string(),
    )
}

async fn fetch_models(config: &BifrostConfig) -> anyhow::Result<Vec<String>> {
    let body = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?
        .get(format!("{}/v1/models", config.url))
        .bearer_auth(&config.vk)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let models = parse_model_ids(&body)?;
    if models.is_empty() {
        anyhow::bail!("bifrost returned no models for this virtual key");
    }
    Ok(models)
}

/// Write pi's bifrost config into the guest. Best-effort throughout: a
/// bifrost hiccup must degrade to "box without seeded auth" (the agent can
/// still /login), never to a failed attach.
pub(crate) async fn seed(sandbox: &Sandbox, config_dir: &Path) {
    let Some(config) = load(config_dir) else {
        return;
    };
    let models = match fetch_models(&config).await {
        Ok(models) => models,
        Err(err) => {
            eprintln!(
                "warning: could not fetch bifrost models ({err}); skipping pi config seeding"
            );
            return;
        }
    };
    if let Err(err) = seed_inner(sandbox, &config, &models).await {
        eprintln!("warning: could not seed pi config into the box: {err}");
    }
}

async fn seed_inner(
    sandbox: &Sandbox,
    config: &BifrostConfig,
    models: &[String],
) -> anyhow::Result<()> {
    let fs = sandbox.fs();
    fs.mkdir(GUEST_PI_DIR).await.ok(); // exists on re-seed
    let write = async |name: &str, body: String| -> anyhow::Result<()> {
        let path = format!("{GUEST_PI_DIR}/{name}");
        fs.write(&path, body.into_bytes()).await?;
        set_mode_600(sandbox, &path).await;
        Ok(())
    };
    write("models.json", models_json(config, models)).await?;
    write("mcp.json", mcp_json(config)).await?;
    // Only when absent: an in-box /model choice writes settings.json and must
    // not be clobbered by the next attach.
    let settings = format!("{GUEST_PI_DIR}/settings.json");
    if !fs.exists(&settings).await.unwrap_or(true)
        && let Some(body) = settings_json(models)
    {
        write("settings.json", body).await?;
    }
    Ok(())
}

/// The VK is a credential: keep the seeded files root-only, like auth.json.
async fn set_mode_600(sandbox: &Sandbox, path: &str) {
    use microsandbox::sandbox::fs::FsSetAttrs;
    let attrs = FsSetAttrs {
        mode: Some(0o600),
        ..Default::default()
    };
    if let Err(err) = sandbox.fs().set_stat(path, true, attrs).await {
        eprintln!("warning: could not set mode 600 on {path} in box: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> BifrostConfig {
        BifrostConfig {
            url: "https://bifrost.example.com".into(),
            vk: "sk-bf-test".into(),
        }
    }

    #[test]
    fn parse_env_reads_both_keys_and_ignores_noise() {
        let config = parse_env(
            "# comment\nBIFROST_URL=https://b.example.com/\nOTHER=x\nBIFROST_VK= sk-bf-1 \n",
        )
        .unwrap();
        assert_eq!(config.url, "https://b.example.com");
        assert_eq!(config.vk, "sk-bf-1");
    }

    #[test]
    fn parse_env_requires_both_keys() {
        assert!(parse_env("BIFROST_URL=https://b.example.com").is_none());
        assert!(parse_env("BIFROST_VK=sk-bf-1").is_none());
        assert!(parse_env("BIFROST_URL=\nBIFROST_VK=").is_none());
    }

    #[test]
    fn parse_model_ids_reads_openai_shape() {
        let body = r#"{"data":[{"id":"p/one","created":1},{"id":"p/two"},{"noid":true}]}"#;
        assert_eq!(parse_model_ids(body).unwrap(), ["p/one", "p/two"]);
        assert!(parse_model_ids("not json").is_err());
    }

    #[test]
    fn models_json_wires_bifrost_provider_with_vk() {
        let body = models_json(&config(), &["p/one".to_string()]);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let provider = &parsed["providers"]["bifrost"];
        assert_eq!(provider["baseUrl"], "https://bifrost.example.com/v1");
        assert_eq!(provider["api"], "openai-completions");
        assert_eq!(provider["apiKey"], "sk-bf-test");
        assert_eq!(provider["models"][0]["id"], "p/one");
    }

    #[test]
    fn mcp_json_points_at_gateway_with_bearer_header() {
        let parsed: serde_json::Value = serde_json::from_str(&mcp_json(&config())).unwrap();
        let server = &parsed["mcpServers"]["bifrost"];
        assert_eq!(server["url"], "https://bifrost.example.com/mcp");
        assert_eq!(server["headers"]["Authorization"], "Bearer sk-bf-test");
    }

    #[test]
    fn settings_json_prefers_coding_models() {
        let body = settings_json(&["p/k3".to_string(), "p/kimi-for-coding".to_string()]).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["defaultProvider"], "bifrost");
        assert_eq!(parsed["defaultModel"], "p/kimi-for-coding");

        let body = settings_json(&["p/only".to_string()]).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["defaultModel"], "p/only");

        assert!(settings_json(&[]).is_none());
    }
}
