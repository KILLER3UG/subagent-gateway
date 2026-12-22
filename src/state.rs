//! Shared application state: settings, registry, store, event bus, job slots.
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;

use crate::agent::inbox::Inbox;
use crate::agent::tools::FileClaims;
use crate::config::Settings;
use crate::events::EventBus;
use crate::prefs::{Prefs, Tunables};
use crate::providers::ProviderRegistry;
use crate::skills::SkillLibrary;
use crate::store::JobStore;

/// How the rest of the gateway reaches a job while it is queued or running.
#[derive(Clone, Default)]
pub struct RunHandle {
    pub cancel: Arc<AtomicBool>,
    pub inbox: Arc<Inbox>,
}

#[derive(Clone)]
pub struct AppState {
    pub settings: Arc<Settings>,
    /// Settings the dashboard can change at runtime (see `prefs`).
    pub prefs: Arc<Prefs>,
    pub registry: Arc<ProviderRegistry>,
    pub store: Arc<JobStore>,
    /// Skills saved once and passed to jobs by name.
    pub skills: Arc<SkillLibrary>,
    pub bus: EventBus,
    pub semaphore: Arc<Semaphore>,
    pub running: Arc<Mutex<HashMap<String, RunHandle>>>,
    /// Files each running job has written, so two jobs never edit one file at once.
    pub claims: FileClaims,
}

impl AppState {
    pub fn new(settings: Settings) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&settings.data_dir)?;
        let registry = ProviderRegistry::load(settings.data_dir.join("providers.json"), settings.secret_store)?;
        let store = JobStore::open(&settings.data_dir.join("sessions.db"))?;
        let recovered = store.recover_orphaned_jobs()?;
        if recovered > 0 {
            tracing::warn!(
                "marked {recovered} orphaned running/queued job(s) as failed on startup"
            );
        }
        let skills = SkillLibrary::open(settings.data_dir.join("skills"))?;
        let prefs = Prefs::load(settings.data_dir.join("settings.json"), &settings)?;
        let semaphore = Arc::new(Semaphore::new(prefs.get().max_parallel.max(1)));
        Ok(Self {
            settings: Arc::new(settings),
            prefs: Arc::new(prefs),
            registry: Arc::new(registry),
            store: Arc::new(store),
            skills: Arc::new(skills),
            bus: EventBus::new(),
            semaphore,
            running: Arc::new(Mutex::new(HashMap::new())),
            claims: FileClaims::default(),
        })
    }

    /// The runtime settings a job starts with.
    pub fn tunables(&self) -> Tunables {
        self.prefs.get()
    }
}
