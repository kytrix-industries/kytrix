use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use arc_swap::ArcSwap;
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::{
    error::ConfigError,
    schema::{AppConfig, NetworkSettings, VenueSettings},
    secret::SecretStore,
    storage::{RecoveryInfo, load_or_recover, save_atomic},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkSnapshot {
    pub settings: NetworkSettings,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VenuesSnapshot {
    pub settings: VenueSettings,
    pub generation: u64,
    pub longbridge_credentials_generation: u64,
}

struct HubWriteState {
    network_generation: u64,
    venues_generation: u64,
    longbridge_credentials_generation: u64,
}

pub struct ConfigHub {
    path: PathBuf,
    current: ArcSwap<AppConfig>,
    write_state: Mutex<HubWriteState>,
    config_tx: watch::Sender<Arc<AppConfig>>,
    network_tx: watch::Sender<Arc<NetworkSnapshot>>,
    venues_tx: watch::Sender<Arc<VenuesSnapshot>>,
    secrets: Arc<dyn SecretStore>,
}

impl ConfigHub {
    pub fn open_at(
        path: PathBuf,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<(Self, Option<RecoveryInfo>), ConfigError> {
        let (config, recovery) = load_or_recover::<AppConfig>(&path)?;
        config.network.validate()?;

        let shared = Arc::new(config);
        let initial_network = Arc::new(NetworkSnapshot {
            settings: shared.network.clone(),
            generation: 1,
        });
        let initial_venues = Arc::new(VenuesSnapshot {
            settings: shared.venues.clone(),
            generation: 1,
            longbridge_credentials_generation: 1,
        });

        let (config_tx, _) = watch::channel(Arc::clone(&shared));
        let (network_tx, _) = watch::channel(initial_network);
        let (venues_tx, _) = watch::channel(initial_venues);

        let hub = Self {
            path,
            current: ArcSwap::from(shared),
            write_state: Mutex::new(HubWriteState {
                network_generation: 1,
                venues_generation: 1,
                longbridge_credentials_generation: 1,
            }),
            config_tx,
            network_tx,
            venues_tx,
            secrets,
        };
        Ok((hub, recovery))
    }

    pub fn current(&self) -> Arc<AppConfig> {
        self.current.load_full()
    }

    pub fn update(
        &self,
        mutate: impl FnOnce(&mut AppConfig) -> Result<(), ConfigError>,
    ) -> Result<Arc<AppConfig>, ConfigError> {
        let mut once = Some(mutate);
        self.update_dyn(&mut |cfg| (once.take().expect("update closure invoked once"))(cfg))
    }

    fn update_dyn(
        &self,
        mutate: &mut dyn FnMut(&mut AppConfig) -> Result<(), ConfigError>,
    ) -> Result<Arc<AppConfig>, ConfigError> {
        let mut state = self.write_state.lock();
        let previous = self.current.load_full();
        let mut candidate = (*previous).clone();
        mutate(&mut candidate)?;
        candidate.network.validate()?;
        save_atomic(&self.path, &candidate)?;

        let network_changed = candidate.network != previous.network;
        let venues_changed = candidate.venues != previous.venues;
        let next = Arc::new(candidate);
        self.current.store(Arc::clone(&next));
        let _ = self.config_tx.send(Arc::clone(&next));

        if network_changed {
            state.network_generation += 1;
            let snapshot = Arc::new(NetworkSnapshot {
                settings: next.network.clone(),
                generation: state.network_generation,
            });
            let _ = self.network_tx.send(snapshot);
        }

        if venues_changed {
            state.venues_generation += 1;
            if next.venues.longbridge_has_credentials != previous.venues.longbridge_has_credentials
            {
                state.longbridge_credentials_generation += 1;
            }
            let snapshot = Arc::new(VenuesSnapshot {
                settings: next.venues.clone(),
                generation: state.venues_generation,
                longbridge_credentials_generation: state.longbridge_credentials_generation,
            });
            let _ = self.venues_tx.send(snapshot);
        }

        Ok(next)
    }

    pub fn bump_longbridge_credentials(&self) -> u64 {
        let mut state = self.write_state.lock();
        state.venues_generation += 1;
        state.longbridge_credentials_generation += 1;
        let current = self.current.load();
        let snapshot = Arc::new(VenuesSnapshot {
            settings: current.venues.clone(),
            generation: state.venues_generation,
            longbridge_credentials_generation: state.longbridge_credentials_generation,
        });
        let _ = self.venues_tx.send(snapshot);
        state.longbridge_credentials_generation
    }

    pub fn bump_network_secrets(&self) -> u64 {
        let mut state = self.write_state.lock();
        state.network_generation += 1;
        let current = self.current.load();
        let snapshot = Arc::new(NetworkSnapshot {
            settings: current.network.clone(),
            generation: state.network_generation,
        });
        let _ = self.network_tx.send(snapshot);
        state.network_generation
    }

    pub fn subscribe_config(&self) -> watch::Receiver<Arc<AppConfig>> {
        self.config_tx.subscribe()
    }

    pub fn subscribe_network(&self) -> watch::Receiver<Arc<NetworkSnapshot>> {
        self.network_tx.subscribe()
    }

    pub fn subscribe_venues(&self) -> watch::Receiver<Arc<VenuesSnapshot>> {
        self.venues_tx.subscribe()
    }

    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Debug for ConfigHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigHub")
            .field("path", &self.path)
            .finish()
    }
}
