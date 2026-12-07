use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub rotation: RotationConfig,
    pub retry: RetryConfig,
    pub quota: QuotaConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    #[serde(default = "default_true")]
    pub enable_web: bool,
    pub accounts_file: PathBuf,
    pub proxy: Option<String>,
    pub api_key: Option<String>,
    pub web_password: Option<String>,
    /// Transport used between this proxy and the ChatGPT Codex backend.
    pub upstream_transport: String,
    pub auto_prompt_cache: bool,
    pub log_level: String,
    pub log_redact_secrets: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RotationConfig {
    pub strategy: String,
    pub cooldown_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RetryConfig {
    pub max_attempts: usize,
    pub timeout_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct QuotaConfig {
    pub refresh_interval_ms: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8318,
            enable_web: true,
            accounts_file: "accounts.json".into(),
            proxy: None,
            api_key: None,
            web_password: None,
            upstream_transport: "wss".into(),
            auto_prompt_cache: true,
            log_level: "info".into(),
            log_redact_secrets: false,
        }
    }
}
impl Default for RotationConfig {
    fn default() -> Self {
        Self {
            strategy: "round_robin".into(),
            cooldown_ms: 60_000,
        }
    }
}
impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            timeout_ms: 300_000,
        }
    }
}
impl Default for QuotaConfig {
    fn default() -> Self {
        Self {
            refresh_interval_ms: 300_000,
        }
    }
}
impl AppConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config = if path.exists() {
            toml::from_str(&std::fs::read_to_string(path).context("read config")?)
                .context("invalid config")?
        } else {
            Self::default()
        };
        config.apply_env_overrides();
        config.validate()?;
        Ok(config)
    }

    pub fn apply_env_overrides(&mut self) {
        if let Ok(key) = std::env::var("CODEX_PROXY_API_KEY") {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                self.server.api_key = Some(trimmed.to_owned());
            }
        }
        if let Ok(pw) = std::env::var("CODEX_PROXY_WEB_PASSWORD") {
            let trimmed = pw.trim();
            if !trimmed.is_empty() {
                self.server.web_password = Some(trimmed.to_owned());
            }
        }
    }

    pub fn effective_web_password(&self) -> Option<&str> {
        self.server
            .web_password
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.server.api_key.as_deref().filter(|s| !s.is_empty()))
    }

    pub fn redacted_view(&self) -> RedactedConfigView {
        RedactedConfigView {
            server: RedactedServerView {
                host: self.server.host.clone(),
                port: self.server.port,
                enable_web: self.server.enable_web,
                accounts_file: self.server.accounts_file.display().to_string(),
                proxy_configured: self
                    .server
                    .proxy
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty()),
                proxy_display: self
                    .server
                    .proxy
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .map(|p| crate::logger::redact_proxy_url(p, true)),
                api_key_configured: self
                    .server
                    .api_key
                    .as_deref()
                    .is_some_and(|k| !k.is_empty()),
                web_password_configured: self
                    .server
                    .web_password
                    .as_deref()
                    .is_some_and(|k| !k.is_empty()),
                upstream_transport: self.server.upstream_transport.clone(),
                auto_prompt_cache: self.server.auto_prompt_cache,
                log_level: self.server.log_level.clone(),
                log_redact_secrets: self.server.log_redact_secrets,
            },
            rotation: self.rotation.clone(),
            retry: self.retry.clone(),
            quota: self.quota.clone(),
        }
    }

    pub fn apply_patch(&self, patch: ConfigPatch) -> Result<(AppConfig, Vec<&'static str>)> {
        let mut next = self.clone();
        let mut restart_required = Vec::new();
        if let Some(s) = patch.server {
            if let Some(host) = s.host {
                let host = host.trim().to_owned();
                if host != next.server.host {
                    next.server.host = host;
                    restart_required.push("server.host");
                }
            }
            if let Some(port) = s.port {
                if port != next.server.port {
                    next.server.port = port;
                    restart_required.push("server.port");
                }
            }
            if let Some(enable_web) = s.enable_web {
                if enable_web != next.server.enable_web {
                    next.server.enable_web = enable_web;
                    restart_required.push("server.enable_web");
                }
            }
            if s.clear_proxy.unwrap_or(false) {
                if next.server.proxy.is_some() {
                    next.server.proxy = None;
                    restart_required.push("server.proxy");
                }
            } else if let Some(proxy) = s.proxy {
                let trimmed = proxy.trim();
                let updated = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                if updated != next.server.proxy {
                    next.server.proxy = updated;
                    restart_required.push("server.proxy");
                }
            }
            if s.clear_api_key.unwrap_or(false) {
                next.server.api_key = None;
            } else if let Some(api_key) = s.api_key {
                let trimmed = api_key.trim();
                if !trimmed.is_empty() {
                    next.server.api_key = Some(trimmed.to_owned());
                }
            }
            if s.clear_web_password.unwrap_or(false) {
                next.server.web_password = None;
            } else if let Some(pw) = s.web_password {
                let trimmed = pw.trim();
                if !trimmed.is_empty() {
                    next.server.web_password = Some(trimmed.to_owned());
                }
            }
            if let Some(transport) = s.upstream_transport {
                next.server.upstream_transport = transport.trim().to_ascii_lowercase();
            }
            if let Some(auto_prompt_cache) = s.auto_prompt_cache {
                next.server.auto_prompt_cache = auto_prompt_cache;
            }
            if let Some(log_level) = s.log_level {
                let level = log_level.trim().to_ascii_lowercase();
                if level != next.server.log_level {
                    next.server.log_level = level;
                    restart_required.push("server.log_level");
                }
            }
            if let Some(redact) = s.log_redact_secrets {
                next.server.log_redact_secrets = redact;
            }
        }
        if let Some(r) = patch.rotation {
            if let Some(strategy) = r.strategy {
                next.rotation.strategy = strategy.trim().to_owned();
            }
            if let Some(cooldown_ms) = r.cooldown_ms {
                next.rotation.cooldown_ms = cooldown_ms;
            }
        }
        if let Some(r) = patch.retry {
            if let Some(max_attempts) = r.max_attempts {
                next.retry.max_attempts = max_attempts;
            }
            if let Some(timeout_ms) = r.timeout_ms {
                next.retry.timeout_ms = timeout_ms;
            }
        }
        if let Some(q) = patch.quota {
            if let Some(refresh_interval_ms) = q.refresh_interval_ms {
                next.quota.refresh_interval_ms = refresh_interval_ms;
            }
        }
        next.validate()?;
        Ok((next, restart_required))
    }
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            ["wss", "http"].contains(&self.server.upstream_transport.as_str()),
            "server.upstream_transport must be wss or http"
        );
        let level = self.server.log_level.trim().to_ascii_lowercase();
        anyhow::ensure!(
            ["error", "warn", "info", "debug", "trace"].contains(&level.as_str()),
            "server.log_level must be error, warn, info, debug, or trace"
        );
        anyhow::ensure!(
            ["round_robin", "priority"].contains(&self.rotation.strategy.as_str()),
            "rotation.strategy must be round_robin or priority"
        );
        anyhow::ensure!(
            self.retry.max_attempts > 0
                && self.retry.timeout_ms > 0
                && self.quota.refresh_interval_ms > 0,
            "timeouts, attempts and refresh interval must be positive"
        );
        if let Some(proxy) = &self.server.proxy {
            let parsed = url::Url::parse(proxy).context("invalid server.proxy URL")?;
            anyhow::ensure!(
                matches!(parsed.scheme(), "http" | "socks5" | "socks5h"),
                "server.proxy must use http://, socks5:// or socks5h:// for WSS"
            );
            anyhow::ensure!(parsed.host_str().is_some(), "server.proxy needs a hostname");
        }
        let ip: std::net::IpAddr = self
            .server
            .host
            .parse()
            .context("server.host must be an IP address")?;
        anyhow::ensure!(
            ip.is_loopback() || self.server.api_key.as_ref().is_some_and(|k| !k.is_empty()),
            "non-loopback listening requires server.api_key"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RedactedConfigView {
    pub server: RedactedServerView,
    pub rotation: RotationConfig,
    pub retry: RetryConfig,
    pub quota: QuotaConfig,
}

#[derive(Clone, Debug, Serialize)]
pub struct RedactedServerView {
    pub host: String,
    pub port: u16,
    pub enable_web: bool,
    pub accounts_file: String,
    pub proxy_configured: bool,
    pub proxy_display: Option<String>,
    pub api_key_configured: bool,
    pub web_password_configured: bool,
    pub upstream_transport: String,
    pub auto_prompt_cache: bool,
    pub log_level: String,
    pub log_redact_secrets: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ConfigPatch {
    pub server: Option<ServerPatch>,
    pub rotation: Option<RotationPatch>,
    pub retry: Option<RetryPatch>,
    pub quota: Option<QuotaPatch>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServerPatch {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub enable_web: Option<bool>,
    pub proxy: Option<String>,
    pub clear_proxy: Option<bool>,
    pub api_key: Option<String>,
    pub clear_api_key: Option<bool>,
    pub web_password: Option<String>,
    pub clear_web_password: Option<bool>,
    pub upstream_transport: Option<String>,
    pub auto_prompt_cache: Option<bool>,
    pub log_level: Option<String>,
    pub log_redact_secrets: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RotationPatch {
    pub strategy: Option<String>,
    pub cooldown_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RetryPatch {
    pub max_attempts: Option<usize>,
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct QuotaPatch {
    pub refresh_interval_ms: Option<u64>,
}

pub fn save_atomic(path: &Path, config: &AppConfig) -> Result<()> {
    config.validate()?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).context("create configuration directory")?;
    }
    let content = toml::to_string_pretty(config)?;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .context("create temporary configuration")?;
        file.write_all(content.as_bytes())
            .context("write temporary configuration")?;
        file.sync_all().context("sync temporary configuration")?;
        drop(file);
        std::fs::rename(&temp, path).context("replace configuration")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Save a supported setting without exposing existing credentials in the UI.
/// Empty proxy/key values clear those optional settings. Changes apply on restart.
pub fn set_value(path: &Path, key: &str, value: &str) -> Result<()> {
    let mut config = AppConfig::load(path)?;
    match key {
        "server.host" => config.server.host = value.to_owned(),
        "server.port" => config.server.port = value.parse().context("invalid port")?,
        "server.enable_web" => {
            config.server.enable_web = value.parse().context("invalid enable_web")?
        }
        "server.proxy" => config.server.proxy = (!value.is_empty()).then(|| value.to_owned()),
        "server.api_key" => config.server.api_key = (!value.is_empty()).then(|| value.to_owned()),
        "server.web_password" => {
            config.server.web_password = (!value.is_empty()).then(|| value.to_owned())
        }
        "server.upstream_transport" => config.server.upstream_transport = value.to_owned(),
        "server.auto_prompt_cache" => {
            config.server.auto_prompt_cache = value.parse().context("invalid auto_prompt_cache")?
        }
        "server.log_level" => config.server.log_level = value.to_ascii_lowercase(),
        "server.log_redact_secrets" => {
            config.server.log_redact_secrets =
                value.parse().context("invalid log_redact_secrets")?
        }
        "rotation.strategy" => config.rotation.strategy = value.to_owned(),
        "rotation.cooldown_ms" => {
            config.rotation.cooldown_ms = value.parse().context("invalid cooldown")?
        }
        "retry.max_attempts" => {
            config.retry.max_attempts = value.parse().context("invalid retry count")?
        }
        "retry.timeout_ms" => config.retry.timeout_ms = value.parse().context("invalid timeout")?,
        "quota.refresh_interval_ms" => {
            config.quota.refresh_interval_ms = value.parse().context("invalid refresh interval")?
        }
        _ => anyhow::bail!("unknown or unsupported configuration key"),
    }
    save_atomic(path, &config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_defaults_to_wss_and_validates_http_and_unknown_values() {
        let mut config: AppConfig = toml::from_str("[server]\nport = 8318\n").unwrap();
        assert_eq!(config.server.upstream_transport, "wss");
        assert_eq!(config.server.log_level, "info");
        assert!(!config.server.log_redact_secrets);
        assert!(config.validate().is_ok());
        config.server.upstream_transport = "http".into();
        assert!(config.validate().is_ok());
        config.server.upstream_transport = "tcp".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn log_level_validates_supported_levels() {
        let mut config = AppConfig::default();
        for level in ["error", "warn", "info", "debug", "trace", "DEBUG", "Info"] {
            config.server.log_level = level.into();
            assert!(config.validate().is_ok(), "{level}");
        }
        for invalid in ["verbose", "all", ""] {
            config.server.log_level = invalid.into();
            assert!(config.validate().is_err(), "{invalid}");
        }
    }
}
