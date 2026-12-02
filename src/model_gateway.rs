//! Seed pi's provider config from an OpenAI-compatible model gateway so boxes start
//! authenticated with no per-box `/login`: one shared virtual key routes both
//! models (OpenAI-compatible `/v1`) and MCP servers (`/mcp`).
//!
//! Config lives in `<config_dir>/model-gateway.env` (KEY=VALUE lines, mode 600):
//!
//! ```sh
//! MODEL_GATEWAY_URL=https://gateway.example.com
//! MODEL_GATEWAY_KEY=your-virtual-key
//! ```
//!
//! Register a source-backed microsandbox secret before boot. On exec/attach,
//! rotate it and seed Pi's files with references to the guest placeholder, not
//! the key itself. Write `settings.json` only when absent.

use std::path::Path;

use microsandbox::{
    NetworkPolicy, NetworkRule, Sandbox, SecretSource,
    sandbox::{SandboxBuilder, SandboxHandle, SandboxModificationBuilder},
};

const GUEST_PI_DIR: &str = "/root/.pi/agent";
pub(crate) const GATEWAY_KEY_ENV: &str = "LILBOX_MODEL_GATEWAY_KEY";
pub(crate) const HOST_KEY_ENV: &str = "LILBOX_HOST_MODEL_GATEWAY_KEY";

pub(crate) struct GatewayConfig {
    url: String,
    host: String,
    pub(crate) vk: String,
    private_rule: Option<NetworkRule>,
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
                "warning: {} is malformed (need a gateway HTTPS URL on port 443, MODEL_GATEWAY_KEY, \
                 and 0 or 1 for optional MODEL_GATEWAY_PRIVATE); skipping Pi config seeding",
                path.display()
            );
            None
        }
    }
}

fn parse_env(raw: &str) -> Option<GatewayConfig> {
    let mut url = None;
    let mut vk = None;
    let mut private = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        match key.trim() {
            "MODEL_GATEWAY_URL" => url = Some(value.trim().trim_end_matches('/').to_owned()),
            "MODEL_GATEWAY_KEY" => vk = Some(value.trim().to_owned()),
            "MODEL_GATEWAY_PRIVATE" => match value.trim() {
                "0" => private = false,
                "1" => private = true,
                _ => return None,
            },
            _ => {}
        }
    }
    let (url, vk) = (reqwest::Url::parse(url.as_deref()?).ok()?, vk?);
    let host = url.host_str()?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
        || vk.is_empty()
        || vk.contains('\0')
    {
        return None;
    }
    let private_rule = if private {
        NetworkPolicy::builder()
            .egress(|e| e.tcp().port(443).allow().domain(host))
            .build()
            .ok()?
            .rules
            .pop()
    } else {
        None
    };
    Some(GatewayConfig {
        url: url.as_str().trim_end_matches('/').into(),
        host: host.into(),
        vk,
        private_rule,
    })
}

pub(crate) fn register(builder: SandboxBuilder, config: Option<&GatewayConfig>) -> SandboxBuilder {
    let Some(config) = config else {
        return builder;
    };
    let builder = if let Some(rule) = &config.private_rule {
        // The split-horizon answer must reach the guest, but only the gateway
        // hostname on TCP/443 gets an exception to the private egress policy.
        builder
            .prepend_network_policy_rules(vec![rule.clone()])
            .network(|n| n.dns_overlay(|dns| dns.rebind_protection(false)))
    } else {
        builder
    };
    builder.secret(|s| {
        s.env(GATEWAY_KEY_ENV)
            .source(SecretSource::env(HOST_KEY_ENV))
            .allow_host(&config.host)
    })
}

pub(crate) async fn prepare_start(sandbox: &SandboxHandle, config: Option<&GatewayConfig>) {
    if let Some(config) = config
        && let Err(err) = update_secret(sandbox.modify().next_start(), config).await
    {
        eprintln!("warning: could not register the gateway key before boot: {err}");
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
                "headers": { "Authorization": format!("Bearer ${{{GATEWAY_KEY_ENV}}}") },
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

async fn fetch_models(sandbox: &Sandbox, config: &GatewayConfig) -> anyhow::Result<Vec<String>> {
    // Prove this guest can authenticate before replacing its Pi config.
    let out = sandbox
        .exec(
            "/bin/sh",
            [
                "-eu",
                "-c",
                r#"exec curl --fail --silent --show-error --max-time 5 -H "Authorization: Bearer $LILBOX_MODEL_GATEWAY_KEY" -- "$1""#,
                "lilbox-model-gateway",
                &format!("{}/v1/models", config.url),
            ],
        )
        .await?;
    if !out.status().success {
        anyhow::bail!("{}", out.stderr()?.trim());
    }
    let body = out.stdout()?;
    let models = parse_model_ids(&body)?;
    if models.is_empty() {
        anyhow::bail!("the gateway returned no models for this virtual key");
    }
    Ok(models)
}

/// Write pi's gateway config into the guest. Best-effort throughout: a
/// gateway hiccup must degrade to "box without seeded auth" (the agent can
/// still /login), never to a failed attach.
pub(crate) async fn seed(sandbox: &Sandbox, config: Option<&GatewayConfig>) {
    let Some(config) = config else {
        return;
    };
    if let Err(err) = update_secret(sandbox.modify(), config).await {
        eprintln!(
            "warning: could not activate the gateway secret ({err}); \
             leaving Pi config unchanged. Restart the box to register it before boot."
        );
        return;
    }
    let models = match fetch_models(sandbox, config).await {
        Ok(models) => models,
        Err(err) => {
            eprintln!(
                "warning: could not fetch gateway models ({err}); skipping pi config seeding"
            );
            return;
        }
    };
    if let Err(err) = seed_inner(sandbox, config, &models).await {
        eprintln!("warning: could not seed pi config into the box: {err}");
    }
}

async fn update_secret(
    modify: SandboxModificationBuilder,
    config: &GatewayConfig,
) -> anyhow::Result<()> {
    modify
        .secret(|s| {
            s.env(GATEWAY_KEY_ENV)
                .source(SecretSource::env(HOST_KEY_ENV))
                .allow_host(&config.host)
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

/// Keep Pi's generated config private, like auth.json.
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
        parse_env("MODEL_GATEWAY_URL=https://gateway.example.com\nMODEL_GATEWAY_KEY=dummy-key")
            .unwrap()
    }

    #[test]
    fn parse_env_reads_both_keys_and_ignores_noise() {
        let config = parse_env(
            "# comment\nMODEL_GATEWAY_URL=https://b.example.com/\nOTHER=x\nMODEL_GATEWAY_KEY= sk-bf-1 \n",
        )
        .unwrap();
        assert_eq!(config.url, "https://b.example.com");
        assert_eq!(config.vk, "sk-bf-1");
        assert!(config.private_rule.is_none());
    }

    #[test]
    fn private_gateway_requires_opt_in_and_allows_only_https() {
        let base = "MODEL_GATEWAY_URL=https://gateway.example.com\nMODEL_GATEWAY_KEY=k";
        assert!(parse_env(base).unwrap().private_rule.is_none());
        assert!(parse_env(&format!("{base}\nMODEL_GATEWAY_PRIVATE=yes")).is_none());
        let rule = parse_env(&format!("{base}\nMODEL_GATEWAY_PRIVATE=1"))
            .unwrap()
            .private_rule
            .unwrap();
        assert_eq!(rule.ports.len(), 1);
        assert_eq!((rule.ports[0].start, rule.ports[0].end), (443, 443));
        assert_eq!(rule.protocols.len(), 1);
    }

    #[test]
    fn parse_env_checks_the_tls_destination() {
        let config =
            parse_env("MODEL_GATEWAY_URL=https://B.example.com:443/path/\nMODEL_GATEWAY_KEY=k")
                .unwrap();
        assert_eq!(config.url, "https://b.example.com/path");
        assert_eq!(config.host, "b.example.com");
        for url in [
            "http://b.example.com",
            "https://b.example.com:8443",
            "https://user@b.example.com",
            "https://b.example.com?query",
            "https://b.example.com#fragment",
            "https://*.example.com",
        ] {
            assert!(
                parse_env(&format!("MODEL_GATEWAY_URL={url}\nMODEL_GATEWAY_KEY=k")).is_none(),
                "{url}"
            );
        }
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
        assert!(!body.contains("dummy-key"));
    }

    #[test]
    fn mcp_json_points_at_gateway_with_interpolated_bearer() {
        let body = mcp_json(&config());
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let server = &parsed["mcpServers"]["gateway"];
        assert_eq!(server["url"], "https://gateway.example.com/mcp");
        assert_eq!(
            server["headers"]["Authorization"],
            format!("Bearer ${{{GATEWAY_KEY_ENV}}}")
        );
        assert!(!body.contains("dummy-key"));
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
