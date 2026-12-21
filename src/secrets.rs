//! Where pasted provider API keys live: the operating system's credential
//! store, never `providers.json`.
//!
//! A stored key is replaced in `providers.json` by a reference (`api_key_ref`)
//! that names its store, so reading it needs no configuration:
//! - `keyring:<target>`: Windows Credential Manager, a generic credential
//!   named `<target>` (`subagent-gateway/<provider>/<id>`).
//! - `memory:<target>`: a map inside this process, gone when it exits. Only
//!   tests choose it.
//!
//! Every key gets a target of its own, so two gateways with different data
//! folders never overwrite each other's keys, and a failed save can delete
//! exactly the entry it made.
//!
//! No error from here ever contains the key.
use std::collections::HashMap;
use std::sync::Mutex;

/// The service name every stored key is filed under.
pub const SERVICE: &str = "subagent-gateway";

/// Where newly pasted keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretBackend {
    /// Windows Credential Manager.
    Os,
    /// A map inside this process, lost when it exits: for tests.
    Memory,
    /// No secure store on this platform: the key stays in `providers.json`.
    PlainText,
}

impl SecretBackend {
    /// Windows Credential Manager on Windows. Elsewhere keys stay in the
    /// file, as before, and the gateway warns about each one.
    pub fn platform_default() -> Self {
        if cfg!(windows) {
            Self::Os
        } else {
            Self::PlainText
        }
    }

    pub fn is_secure(self) -> bool {
        self != Self::PlainText
    }

    /// Where pasted keys go, in words; `None` when they stay in the file.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Os => Some("Windows Credential Manager"),
            Self::Memory => Some("the gateway's memory"),
            Self::PlainText => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SecretError(pub String);

const KEYRING: &str = "keyring:";
const MEMORY: &str = "memory:";

/// Where a reference points, in words a person reads.
pub fn store_label(reference: &str) -> &'static str {
    if reference.starts_with(KEYRING) {
        "Windows Credential Manager"
    } else if reference.starts_with(MEMORY) {
        "the gateway's memory"
    } else {
        "an unknown key store"
    }
}

/// The short form shown as a provider's `api_key_source`.
pub fn source_name(reference: &str) -> &'static str {
    if reference.starts_with(KEYRING) {
        "keyring"
    } else if reference.starts_with(MEMORY) {
        "memory"
    } else {
        "unknown"
    }
}

/// Save `key` for `provider`, returning the reference to keep in
/// `providers.json`; `None` when the backend is plain text.
pub fn store(backend: SecretBackend, provider: &str, key: &str) -> Result<Option<String>, SecretError> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let target = format!("{SERVICE}/{provider}/{}", &id[..12]);
    match backend {
        SecretBackend::PlainText => Ok(None),
        SecretBackend::Memory => {
            memory().lock().unwrap_or_else(|e| e.into_inner()).insert(target.clone(), key.to_string());
            Ok(Some(format!("{MEMORY}{target}")))
        }
        SecretBackend::Os => {
            os::set(&target, provider, key)?;
            Ok(Some(format!("{KEYRING}{target}")))
        }
    }
}

/// The key a reference points to.
pub fn read(reference: &str) -> Result<String, SecretError> {
    if let Some(target) = reference.strip_prefix(KEYRING) {
        return os::get(target);
    }
    if let Some(target) = reference.strip_prefix(MEMORY) {
        return memory()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(target)
            .cloned()
            .ok_or_else(missing_from(reference));
    }
    Err(SecretError(
        "the saved key reference names no known key store; paste the key again".into(),
    ))
}

/// Remove the key a reference points to. A key that is already gone is fine.
pub fn delete(reference: &str) -> Result<(), SecretError> {
    if let Some(target) = reference.strip_prefix(KEYRING) {
        return os::delete(target);
    }
    if let Some(target) = reference.strip_prefix(MEMORY) {
        memory().lock().unwrap_or_else(|e| e.into_inner()).remove(target);
    }
    Ok(())
}

fn missing_from(reference: &str) -> impl FnOnce() -> SecretError + '_ {
    move || {
        SecretError(format!(
            "the saved key is missing from {}; paste it again",
            store_label(reference)
        ))
    }
}

fn memory() -> &'static Mutex<HashMap<String, String>> {
    static STORE: std::sync::OnceLock<Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(windows)]
mod os {
    use super::{missing_from, SecretError, KEYRING, SERVICE};

    fn entry(target: &str, user: &str) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new_with_target(target, SERVICE, user).map_err(describe)
    }

    /// keyring's own messages can quote what it was handed (`BadEncoding`
    /// carries the stored bytes), so only these words leave this module.
    fn describe(error: keyring::Error) -> SecretError {
        SecretError(match error {
            keyring::Error::NoEntry => "the saved key is missing from Windows Credential Manager; paste it again".into(),
            keyring::Error::TooLong(..) => "the key is too long for Windows Credential Manager".into(),
            keyring::Error::PlatformFailure(os) | keyring::Error::NoStorageAccess(os) => {
                format!("Windows Credential Manager failed: {os}")
            }
            keyring::Error::BadEncoding(_) => {
                "the saved key in Windows Credential Manager is not text; paste it again".into()
            }
            _ => "Windows Credential Manager refused the request".into(),
        })
    }

    pub fn set(target: &str, provider: &str, key: &str) -> Result<(), SecretError> {
        entry(target, provider)?.set_password(key).map_err(describe)
    }

    pub fn get(target: &str) -> Result<String, SecretError> {
        let reference = format!("{KEYRING}{target}");
        match entry(target, "api_key")?.get_password() {
            Ok(key) => Ok(key),
            Err(keyring::Error::NoEntry) => Err(missing_from(&reference)()),
            Err(error) => Err(describe(error)),
        }
    }

    pub fn delete(target: &str) -> Result<(), SecretError> {
        match entry(target, "api_key")?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(describe(error)),
        }
    }
}

#[cfg(not(windows))]
mod os {
    use super::SecretError;

    const UNSUPPORTED: &str =
        "this gateway was built without Windows Credential Manager, so it cannot read keys saved there";

    pub fn set(_target: &str, _provider: &str, _key: &str) -> Result<(), SecretError> {
        Err(SecretError(UNSUPPORTED.into()))
    }

    pub fn get(_target: &str) -> Result<String, SecretError> {
        Err(SecretError(UNSUPPORTED.into()))
    }

    pub fn delete(_target: &str) -> Result<(), SecretError> {
        Err(SecretError(UNSUPPORTED.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_key_round_trips_and_deletes() {
        let reference = store(SecretBackend::Memory, "p", "sk-round-trip").unwrap().unwrap();
        assert!(reference.starts_with("memory:subagent-gateway/p/"), "{reference}");
        assert!(!reference.contains("sk-round-trip"));
        assert_eq!(read(&reference).unwrap(), "sk-round-trip");
        delete(&reference).unwrap();
        let error = read(&reference).unwrap_err();
        assert!(error.0.contains("missing"), "{error}");
        delete(&reference).expect("deleting twice is fine");
    }

    #[test]
    fn every_key_gets_its_own_target() {
        let a = store(SecretBackend::Memory, "p", "one").unwrap().unwrap();
        let b = store(SecretBackend::Memory, "p", "two").unwrap().unwrap();
        assert_ne!(a, b);
        assert_eq!(read(&a).unwrap(), "one");
        assert_eq!(read(&b).unwrap(), "two");
    }

    #[test]
    fn plain_text_stores_nothing() {
        assert_eq!(store(SecretBackend::PlainText, "p", "k").unwrap(), None);
    }

    #[test]
    fn an_unknown_reference_is_an_error_without_echoing_it() {
        let error = read("vault:secret-looking-thing").unwrap_err();
        assert!(!error.0.contains("secret-looking-thing"), "{error}");
    }
}
