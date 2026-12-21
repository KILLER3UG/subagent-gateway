//! Provider registry: the list of providers and their models, stored in a JSON file.
pub mod adapters;
pub mod detect;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

pub const PROTOCOL_AUTO: &str = "auto";
pub const PROTOCOL_CLI: &str = "cli";

fn default_protocol() -> String {
    PROTOCOL_AUTO.to_string()
}

/// Seconds per model reply when neither the job, the provider nor
/// SUBAGENT_PROVIDER_TIMEOUT says otherwise.
pub const DEFAULT_TIMEOUT_S: f64 = 300.0;

/// Provider files written before the timeout became configurable stored the
/// old default on every provider, chosen or not.
const LEGACY_DEFAULT_TIMEOUT_S: f64 = 120.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provider {
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    /// The key itself, or a `$ENV_VAR` reference to it. Prefer `api_key_env`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Name of the environment variable that holds the key: keeps it out of this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Seconds per model reply; unset means the gateway default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

impl Provider {
    pub fn effective_protocol(&self) -> String {
        if self.protocol != PROTOCOL_AUTO {
            return self.protocol.clone();
        }
        self.detected_protocol
            .clone()
            .unwrap_or_else(|| PROTOCOL_AUTO.to_string())
    }

    /// Seconds to wait for one reply. Jobs set `timeout_s` before running.
    pub fn timeout(&self) -> f64 {
        self.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProviderFile {
    #[serde(default)]
    providers: Vec<Provider>,
}

pub struct ProviderRegistry {
    path: PathBuf,
    inner: RwLock<BTreeMap<String, Provider>>,
}

impl ProviderRegistry {
    pub fn load(path: PathBuf) -> AppResult<Self> {
        let providers = if path.exists() {
            let text = fs::read_to_string(&path).map_err(|error| {
                AppError::Internal(format!("could not read {}: {error}", path.display()))
            })?;
            serde_json::from_str::<ProviderFile>(&text)
                .map_err(|error| {
                    AppError::Internal(format!(
                        "invalid JSON in {}: {error} (refusing to start and overwrite it)",
                        path.display()
                    ))
                })?
                .providers
        } else {
            Vec::new()
        };
        let providers: Vec<Provider> = providers
            .into_iter()
            .map(|mut provider| {
                if provider.timeout_s == Some(LEGACY_DEFAULT_TIMEOUT_S) {
                    tracing::info!(
                        "provider {}: timeout_s 120 was the old default, using the gateway's \
                         (SUBAGENT_PROVIDER_TIMEOUT); set another value to override it",
                        provider.name
                    );
                    provider.timeout_s = None;
                }
                if adapters::key_source(&provider).as_deref() == Some("file") {
                    tracing::warn!(
                        "provider {}: its API key is stored in plain text in {}. Move it to an \
                         environment variable and register the provider with \
                         \"api_key_env\": \"VAR_NAME\"",
                        provider.name,
                        path.display()
                    );
                }
                provider
            })
            .collect();
        let map = providers
            .into_iter()
            .map(|provider| (provider.name.clone(), provider))
            .collect();
        Ok(Self {
            path,
            inner: RwLock::new(map),
        })
    }

    /// Environment variable names holding provider API keys, so subagent shell
    /// commands can strip them.
    pub fn secret_env_vars(&self) -> Vec<String> {
        let mut vars = Vec::new();
        for provider in self.list() {
            if let Some(name) = provider.api_key_env {
                if !name.is_empty() && !vars.contains(&name) {
                    vars.push(name);
                }
            } else if let Some(raw) = provider.api_key {
                if let Some(rest) = raw.strip_prefix('$') {
                    let name = rest.trim_start_matches('{').trim_end_matches('}').to_string();
                    if !name.is_empty() && !vars.contains(&name) {
                        vars.push(name);
                    }
                }
            }
        }
        vars
    }

    pub fn list(&self) -> Vec<Provider> {
        self.inner.read().unwrap().values().cloned().collect()
    }

    pub fn get(&self, name: &str) -> AppResult<Provider> {
        self.inner
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("unknown provider: {name}")))
    }

    pub fn upsert(&self, provider: Provider) -> AppResult<Provider> {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let mut next = map.clone();
        next.insert(provider.name.clone(), provider.clone());
        self.save(&next)?;
        *map = next;
        Ok(provider)
    }

    pub fn update_detection(
        &self,
        name: &str,
        protocol: Option<&str>,
        discovered: Vec<String>,
    ) -> AppResult<Provider> {
        self.update_detection_with_mode(name, protocol, discovered, false)
    }

    pub fn update_detection_with_mode(
        &self,
        name: &str,
        protocol: Option<&str>,
        discovered: Vec<String>,
        replace_models: bool,
    ) -> AppResult<Provider> {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let mut next = map.clone();
        let provider = next
            .get_mut(name)
            .ok_or_else(|| AppError::NotFound(format!("unknown provider: {name}")))?;
        if let Some(protocol) = protocol {
            provider.detected_protocol = Some(protocol.to_string());
        }
        if replace_models && !discovered.is_empty() {
            provider.models = discovered;
        } else {
            for model in discovered {
                if !provider.models.contains(&model) {
                    provider.models.push(model);
                }
            }
        }
        if provider.default_model.is_none()
            || (replace_models
                && !provider.models.is_empty()
                && !provider
                    .default_model
                    .as_deref()
                    .is_some_and(|d| provider.models.iter().any(|m| m == d)))
        {
            provider.default_model = provider.models.first().cloned();
        }
        let out = provider.clone();
        self.save(&next)?;
        *map = next;
        Ok(out)
    }

    pub fn delete(&self, name: &str) -> AppResult<()> {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(name) {
            return Err(AppError::NotFound(format!("unknown provider: {name}")));
        }
        let mut next = map.clone();
        next.remove(name);
        self.save(&next)?;
        *map = next;
        Ok(())
    }

    /// Turn an optional (provider, model) pair into a concrete one.
    pub fn resolve(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> AppResult<(Provider, String)> {
        let providers = self.inner.read().unwrap().clone();

        if let Some(name) = provider {
            let p = providers
                .get(name)
                .ok_or_else(|| AppError::NotFound(format!("unknown provider: {name}")))?;
            let model = model
                .map(str::to_string)
                .or_else(|| p.default_model.clone())
                .or_else(|| p.models.first().cloned())
                .or_else(|| (p.effective_protocol() == PROTOCOL_CLI).then(|| "cli".to_string()))
                .ok_or_else(|| {
                    AppError::BadRequest(format!("provider {name} has no model configured"))
                })?;
            return Ok((p.clone(), model));
        }

        if let Some(model) = model {
            if let Some((prefix, rest)) = model.split_once('/') {
                if let Some(p) = providers.get(prefix) {
                    return Ok((p.clone(), rest.to_string()));
                }
            }
            let mut hits = Vec::new();
            for p in providers.values() {
                let mut served = p.models.clone();
                if let Some(default) = &p.default_model {
                    if !served.contains(default) {
                        served.push(default.clone());
                    }
                }
                if served.iter().any(|m| m == model) {
                    hits.push(p);
                }
            }
            match hits.len() {
                1 => return Ok((hits[0].clone(), model.to_string())),
                0 => {
                    return Err(AppError::NotFound(format!(
                        "no provider serves model: {model}"
                    )))
                }
                _ => {
                    let names = hits
                        .iter()
                        .map(|p| p.name.clone())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(AppError::BadRequest(format!(
                        "model {model} is ambiguous; prefix it with a provider ({names})"
                    )));
                }
            }
        }

        if providers.len() == 1 {
            let p = providers.values().next().unwrap();
            let model = p
                .default_model
                .clone()
                .or_else(|| p.models.first().cloned())
                .or_else(|| (p.effective_protocol() == PROTOCOL_CLI).then(|| "cli".to_string()))
                .ok_or_else(|| {
                    AppError::BadRequest(format!("provider {} has no model configured", p.name))
                })?;
            return Ok((p.clone(), model));
        }

        Err(AppError::BadRequest(
            "specify provider and/or model (see GET /providers)".into(),
        ))
    }

    /// Hold the write lock across the whole read-modify-write, and retry the
    /// replace: on Windows it fails with a sharing violation while a reader
    /// has the destination open.
    fn save(&self, map: &BTreeMap<String, Provider>) -> AppResult<()> {
        let file = ProviderFile {
            providers: map.values().cloned().collect(),
        };
        let json = serde_json::to_string_pretty(&file)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        let mut last_error = None;
        for _ in 0..10 {
            match fs::rename(&tmp, &self.path) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    last_error = Some(error);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(AppError::Internal(format!(
            "could not save providers file: {}",
            last_error.unwrap()
        )))
    }
}
