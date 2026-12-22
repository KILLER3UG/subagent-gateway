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
use crate::secrets::{self, SecretBackend};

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
    /// A `$ENV_VAR` reference to the key. A pasted key passes through here
    /// only until it is saved: the registry then moves it to the secret store
    /// (`api_key_ref`), except on platforms without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Where the pasted key is kept, e.g. `keyring:subagent-gateway/openai/1a2b3c4d5e6f`
    /// for Windows Credential Manager. Never the key itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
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

    /// The key itself when `api_key` holds one (not a `$ENV_VAR` reference).
    pub fn plain_key(&self) -> Option<&str> {
        self.api_key
            .as_deref()
            .filter(|key| !key.is_empty() && !key.starts_with('$'))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProviderFile {
    #[serde(default)]
    providers: Vec<Provider>,
}

/// Whether two base URLs name the same server: a saved key goes only to the
/// URL it was saved for, and a trailing slash does not make a new one.
pub fn same_url(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

pub struct ProviderRegistry {
    path: PathBuf,
    /// Where pasted keys go when a provider is saved.
    secrets: SecretBackend,
    inner: RwLock<BTreeMap<String, Provider>>,
}

impl ProviderRegistry {
    pub fn load(path: PathBuf, secrets: SecretBackend) -> AppResult<Self> {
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
                provider
            })
            .collect();
        let map = providers
            .into_iter()
            .map(|provider| (provider.name.clone(), provider))
            .collect();
        let registry = Self {
            path,
            secrets,
            inner: RwLock::new(map),
        };
        registry.secure_plain_keys();
        Ok(registry)
    }

    /// Move keys that an older version (or a hand edit) left in plain text
    /// into the secret store, and rewrite the file without them. Where that is
    /// not possible the key keeps working from the file, with a warning.
    fn secure_plain_keys(&self) {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let mut next = map.clone();
        let mut stored = Vec::new();
        let mut replaced = Vec::new();
        for provider in next.values_mut() {
            if provider.plain_key().is_none() {
                continue;
            }
            let old_ref = provider.api_key_ref.clone();
            match self.secure(provider) {
                Ok(Some(reference)) => {
                    stored.push(reference);
                    replaced.extend(old_ref);
                }
                Ok(None) => tracing::warn!(
                    "provider {}: its API key is stored in plain text in {}: this platform has no \
                     supported secure key store. Prefer an environment variable: register the \
                     provider with \"api_key_env\": \"VAR_NAME\"",
                    provider.name,
                    self.path.display()
                ),
                Err(error) => tracing::warn!(
                    "provider {}: its API key is still in plain text in {}: {error}",
                    provider.name,
                    self.path.display()
                ),
            }
        }
        if stored.is_empty() {
            return;
        }
        match self.save(&next) {
            Ok(()) => {
                *map = next;
                for reference in replaced {
                    forget_secret(&reference);
                }
                tracing::info!(
                    "moved {} plain-text API key(s) from {} to {}",
                    stored.len(),
                    self.path.display(),
                    secrets::store_label(&stored[0])
                );
            }
            Err(error) => {
                for reference in stored {
                    forget_secret(&reference);
                }
                tracing::warn!(
                    "could not rewrite {} without its plain-text API keys: {error}",
                    self.path.display()
                );
            }
        }
    }

    /// Put a pasted key into the secret store and keep only its reference.
    /// Returns the new reference; `None` when there was no pasted key, or the
    /// platform has no secure store (the key then stays in the file).
    fn secure(&self, provider: &mut Provider) -> AppResult<Option<String>> {
        let Some(key) = provider.plain_key() else {
            return Ok(None);
        };
        match secrets::store(self.secrets, &provider.name, key) {
            Ok(Some(reference)) => {
                provider.api_key = None;
                provider.api_key_ref = Some(reference.clone());
                Ok(Some(reference))
            }
            Ok(None) => Ok(None),
            Err(error) => Err(AppError::Internal(format!(
                "could not save the API key for provider {}: {error}",
                provider.name
            ))),
        }
    }

    /// Whether pasted keys are kept out of `providers.json`.
    pub fn stores_keys_securely(&self) -> bool {
        self.secrets.is_secure()
    }

    /// Where pasted keys go, in words; `None` when they stay in the file.
    pub fn key_store(&self) -> Option<&'static str> {
        self.secrets.label()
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

    /// Save a provider. A pasted key in `api_key` goes to the secret store
    /// first, so the file only ever holds its reference; a key the provider
    /// no longer uses is removed from the store once the file is saved.
    pub fn upsert(&self, provider: Provider) -> AppResult<Provider> {
        // A reference can only have been read from here: that key was kept.
        let keep_key = provider.api_key_ref.is_some() && provider.api_key.is_none();
        self.upsert_after_wait(provider, keep_key, None)
    }

    /// Save a provider built from one read earlier: an API upsert waits on
    /// network probes in between, while other saves go through.
    ///
    /// - `keep_key`: the caller named no key, so the provider keeps its current
    ///   one. The key fields in `provider` are ignored, as they may be stale.
    /// - `read_url`: the caller named no URL, and `provider` has this one from
    ///   the earlier read. If it has changed since, nothing is saved.
    pub fn upsert_after_wait(
        &self,
        mut provider: Provider,
        keep_key: bool,
        read_url: Option<&str>,
    ) -> AppResult<Provider> {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let current = map.get(&provider.name);
        if let Some(read_url) = read_url {
            require_url(&provider.name, current, read_url)?;
        }
        let old_ref = current.and_then(|existing| existing.api_key_ref.clone());
        if keep_key {
            // Decided here, under the lock: another save may have replaced the
            // key or moved the provider since this one read it. A key stays
            // with the URL it was saved for, so a different URL gets none.
            let kept = current.filter(|existing| same_url(&existing.base_url, &provider.base_url));
            provider.api_key = kept.and_then(|existing| existing.api_key.clone());
            provider.api_key_ref = kept.and_then(|existing| existing.api_key_ref.clone());
            provider.api_key_env = kept.and_then(|existing| existing.api_key_env.clone());
        }
        let new_ref = self.secure(&mut provider)?;
        let mut next = map.clone();
        next.insert(provider.name.clone(), provider.clone());
        if let Err(error) = self.save(&next) {
            if let Some(reference) = new_ref {
                forget_secret(&reference);
            }
            return Err(error);
        }
        *map = next;
        if let Some(old) = old_ref.filter(|old| provider.api_key_ref.as_ref() != Some(old)) {
            forget_secret(&old);
        }
        Ok(provider)
    }

    /// Record what `probed_url` answered. If the provider has moved to another
    /// URL meanwhile, that says nothing about it and nothing is saved.
    pub fn update_detection(
        &self,
        name: &str,
        probed_url: &str,
        protocol: Option<&str>,
        discovered: Vec<String>,
        replace_models: bool,
    ) -> AppResult<Provider> {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(name) {
            require_url(name, map.get(name), probed_url)?;
        }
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
        let removed = next.remove(name);
        self.save(&next)?;
        *map = next;
        if let Some(reference) = removed.and_then(|provider| provider.api_key_ref) {
            forget_secret(&reference);
        }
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

/// Fail unless the provider still has the URL a slow request started from.
fn require_url(name: &str, current: Option<&Provider>, url: &str) -> AppResult<()> {
    if current.is_some_and(|provider| same_url(&provider.base_url, url)) {
        return Ok(());
    }
    Err(AppError::Conflict(format!(
        "provider {name} was moved to another base URL or deleted while this request was \
         waiting, so nothing was saved; try again"
    )))
}

/// Remove a key the registry no longer refers to. A failure is logged, not
/// returned: the provider change it follows has already been saved.
fn forget_secret(reference: &str) {
    if let Err(error) = secrets::delete(reference) {
        tracing::warn!(
            "could not remove an unused API key from {}: {error}",
            secrets::store_label(reference)
        );
    }
}
