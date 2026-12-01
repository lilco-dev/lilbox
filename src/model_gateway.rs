//! Seed pi's provider config from an OpenAI-compatible model gateway so boxes start
//! authenticated with no per-box `/login`: one shared virtual key routes both
//! models (OpenAI-compatible `/v1`) and MCP servers (`/mcp`).
//!
//! Config lives in `<config_dir>/model-gateway.env` (KEY=VALUE lines, mode 600):
//!
//! ```sh
//! MODEL_GATEWAY_URL=https://gateway.example.com
//! MODEL_GATEWAY_KEY=sk-bf-...
//! ```
//!
//! Seeding runs before every guest exec/attach: the key is upserted as a
//! microsandbox secret (the guest holds only a placeholder; the real value is
//! substituted on the wire, only for HTTPS to the gateway host — rotation in
//! the env file propagates on the next attach), and `models.json` / `mcp.json`
//! reference it via `$`-interpolation. `settings.json` is written only when
//! absent — an in-box `/model` choice must survive. Key material is never
//! written into the guest.

use std::path::Path;
use std::time::Duration;

use microsandbox::Sandbox;

const GUEST_PI_DIR: &str = "/root/.pi/agent";

pub(crate) struct GatewayConfig {
    pub(crate) url: String,
    pub(crate) vk: String,
    /// Optional IP to pin the gateway's hostname to in the guest's
    /// /etc/hosts. Boxes can't use the host's split-horizon DNS, and the
    /// gateway is typically tailnet-only: with tailnet-joined boxes
    /// (`new --tailnet`), pin the gateway's 100.x address here.
    pub(crate) ip: Option<std::net::IpAddr>,
}

/// Load `<config_dir>/model-gateway.env`. `None` when the file is absent (feature
/// off) or malformed (warned — a broken file must not break box attach).
pub(crate) fn load(config_dir: &Path) -> Option<GatewayConfig> {
    let path = config_dir.join("model-gateway.env");
    let raw = std::fs::read_to_string(&path).ok()?;
    match parse_env(&raw) {
        Some(config) => Some(config),
        None => {
            eprintln!(
                "warning: {} is malformed (need MODEL_GATEWAY_URL, MODEL_GATEWAY_KEY, and a valid IP \
                 for an optional MODEL_GATEWAY_IP); skipping pi config seeding",
                path.display()
            );
            None
        }
    }
}

fn parse_env(raw: &str) -> Option<GatewayConfig> {
    let mut url = None;
    let mut vk = None;
    let mut ip = None;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        match key.trim() {
            "MODEL_GATEWAY_URL" => url = Some(value.trim().trim_end_matches('/').to_owned()),
            "MODEL_GATEWAY_KEY" => vk = Some(value.trim().to_owned()),
            "MODEL_GATEWAY_IP" => ip = Some(value.trim().parse().ok()?),
            _ => {}
        }
    }
    match (url, vk) {
        (Some(url), Some(vk)) if !url.is_empty() && !vk.is_empty() => {
            Some(GatewayConfig { url, vk, ip })
        }
        _ => None,
    }
}

/// Hostname of the gateway URL (`https://host[:port][/…]` -> `host`).
fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.split('/').next().unwrap_or(rest);
    rest.split(':').next().unwrap_or(rest)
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

/// Guest env var carrying the gateway key. The guest only ever holds
/// microsandbox's placeholder for it; the real key is substituted on the wire,
/// and only for HTTPS requests to the gateway host (see `ensure_secret`).
pub(crate) const GATEWAY_KEY_ENV: &str = "LILBOX_MODEL_GATEWAY_KEY";

/// pi `models.json`: the gateway as an openai-completions provider. The
/// apiKey is `$`-interpolated from the secret env var at request time — the
/// key material itself is never written into the guest.
fn models_json(config: &GatewayConfig, models: &[String]) -> String {
    let entries: Vec<serde_json::Value> = models
        .iter()
        .map(|id| serde_json::json!({ "id": id }))
        .collect();
    serde_json::json!({
        "providers": {
            "gateway": {
                "baseUrl": format!("{}/v1", config.url),
                "api": "openai-completions",
                "apiKey": format!("${GATEWAY_KEY_ENV}"),
                "models": entries,
            }
        }
    })
    .to_string()
}

/// pi `mcp.json`: the gateway's MCP endpoint as one HTTP server.
fn mcp_json(config: &GatewayConfig) -> String {
    serde_json::json!({
        "mcpServers": {
            "gateway": {
                "url": format!("{}/mcp", config.url),
                "headers": { "Authorization": format!("Bearer ${GATEWAY_KEY_ENV}") },
                "description": "MCP servers routed through the model gateway",
            }
        }
    })
    .to_string()
}

/// pi `settings.json`: start on a gateway model so a fresh box needs no /model
/// or /login. Prefer a coding-tuned ID when the VK exposes one.
fn settings_json(models: &[String]) -> Option<String> {
    let default = models
        .iter()
        .find(|id| id.contains("coding"))
        .or_else(|| models.first())?;
    Some(
        serde_json::json!({
            "defaultProvider": "gateway",
            "defaultModel": default,
        })
        .to_string(),
    )
}

async fn fetch_models(config: &GatewayConfig) -> anyhow::Result<Vec<String>> {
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
        anyhow::bail!("the gateway returned no models for this virtual key");
    }
    Ok(models)
}

/// Write pi's gateway config into the guest. Best-effort throughout: a
/// gateway hiccup must degrade to "box without seeded auth" (the agent can
/// still /login), never to a failed attach.
pub(crate) async fn seed(sandbox: &Sandbox, config_dir: &Path) {
    let Some(config) = load(config_dir) else {
        return;
    };
    let models = match fetch_models(&config).await {
        Ok(models) => models,
        Err(err) => {
            eprintln!(
                "warning: could not fetch gateway models ({err}); skipping pi config seeding"
            );
            return;
        }
    };
    if let Err(err) = ensure_secret(sandbox, &config).await {
        eprintln!(
            "warning: could not attach the gateway key secret to the box ({err}); \
             the seeded config will not authenticate until the box is recreated"
        );
    }
    if let Err(err) = seed_inner(sandbox, &config, &models).await {
        eprintln!("warning: could not seed pi config into the box: {err}");
    }
}

/// Upsert the gateway key as a microsandbox secret on the box: the guest sees
/// a placeholder in `$LILBOX_MODEL_GATEWAY_KEY`, and the real key is
/// substituted on the wire only for HTTPS requests to the gateway host.
/// Upsert semantics rotate the material on every attach, so key rotation in
/// model-gateway.env propagates without recreating boxes.
async fn ensure_secret(sandbox: &Sandbox, config: &GatewayConfig) -> anyhow::Result<()> {
    let host = url_host(&config.url).to_owned();
    sandbox
        .modify()
        .secret(|s| {
            s.env(GATEWAY_KEY_ENV)
                .value(config.vk.clone())
                .allow_host(host)
        })
        .apply()
        .await?;
    Ok(())
}

async fn seed_inner(
    sandbox: &Sandbox,
    config: &GatewayConfig,
    models: &[String],
) -> anyhow::Result<()> {
    // Pin the gateway hostname when MODEL_GATEWAY_IP is set — boxes can't use the
    // host's split-horizon DNS. Replace any prior pin for the same host so a
    // changed IP propagates on the next attach.
    if let Some(ip) = config.ip {
        let host = url_host(&config.url);
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            anyhow::bail!("MODEL_GATEWAY_URL host '{host}' is not a plain hostname");
        }
        let script = format!(
            "sed -i '/[[:space:]]{host}$/d' /etc/hosts && printf '%s %s\\n' {ip} {host} >> /etc/hosts"
        );
        let out = sandbox.shell(&script).await?;
        if !out.status().success {
            anyhow::bail!(
                "could not pin {host} in the guest /etc/hosts: {}",
                out.stderr().unwrap_or_default()
            );
        }
    }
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

    fn config() -> GatewayConfig {
        GatewayConfig {
            url: "https://gateway.example.com".into(),
            vk: "sk-bf-test".into(),
            ip: None,
        }
    }

    #[test]
    fn parse_env_reads_both_keys_and_ignores_noise() {
        let config = parse_env(
            "# comment\nMODEL_GATEWAY_URL=https://b.example.com/\nOTHER=x\nMODEL_GATEWAY_KEY= sk-bf-1 \n",
        )
        .unwrap();
        assert_eq!(config.url, "https://b.example.com");
        assert_eq!(config.vk, "sk-bf-1");
        assert_eq!(config.ip, None);
    }

    #[test]
    fn parse_env_accepts_an_optional_valid_ip_and_rejects_junk() {
        let config =
            parse_env("MODEL_GATEWAY_URL=https://b.example.com\nMODEL_GATEWAY_KEY=k\nMODEL_GATEWAY_IP=100.64.0.7\n")
                .unwrap();
        assert_eq!(config.ip, Some("100.64.0.7".parse().unwrap()));
        assert!(
            parse_env("MODEL_GATEWAY_URL=https://b.example.com\nMODEL_GATEWAY_KEY=k\nMODEL_GATEWAY_IP=nope\n")
                .is_none()
        );
    }

    #[test]
    fn url_host_strips_scheme_port_and_path() {
        assert_eq!(url_host("https://b.example.com"), "b.example.com");
        assert_eq!(url_host("https://b.example.com:8443/x"), "b.example.com");
        assert_eq!(url_host("b.example.com/v1"), "b.example.com");
    }

    #[test]
    fn parse_env_requires_both_keys() {
        assert!(parse_env("MODEL_GATEWAY_URL=https://b.example.com").is_none());
        assert!(parse_env("MODEL_GATEWAY_KEY=sk-bf-1").is_none());
        assert!(parse_env("MODEL_GATEWAY_URL=\nMODEL_GATEWAY_KEY=").is_none());
    }

    #[test]
    fn parse_model_ids_reads_openai_shape() {
        let body = r#"{"data":[{"id":"p/one","created":1},{"id":"p/two"},{"noid":true}]}"#;
        assert_eq!(parse_model_ids(body).unwrap(), ["p/one", "p/two"]);
        assert!(parse_model_ids("not json").is_err());
    }

    #[test]
    fn models_json_uses_env_interpolation_never_the_key() {
        let body = models_json(&config(), &["p/one".to_string()]);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let provider = &parsed["providers"]["gateway"];
        assert_eq!(provider["baseUrl"], "https://gateway.example.com/v1");
        assert_eq!(provider["api"], "openai-completions");
        assert_eq!(provider["apiKey"], format!("${GATEWAY_KEY_ENV}"));
        assert_eq!(provider["models"][0]["id"], "p/one");
        // The whole point: key material must never land in the guest file.
        assert!(!body.contains("sk-bf-test"));
    }

    #[test]
    fn mcp_json_points_at_gateway_with_interpolated_bearer() {
        let body = mcp_json(&config());
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let server = &parsed["mcpServers"]["gateway"];
        assert_eq!(server["url"], "https://gateway.example.com/mcp");
        assert_eq!(
            server["headers"]["Authorization"],
            format!("Bearer ${GATEWAY_KEY_ENV}")
        );
        assert!(!body.contains("sk-bf-test"));
    }

    #[test]
    fn settings_json_prefers_coding_models() {
        let body = settings_json(&["p/k3".to_string(), "p/kimi-for-coding".to_string()]).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["defaultProvider"], "gateway");
        assert_eq!(parsed["defaultModel"], "p/kimi-for-coding");

        let body = settings_json(&["p/only".to_string()]).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["defaultModel"], "p/only");

        assert!(settings_json(&[]).is_none());
    }
}
