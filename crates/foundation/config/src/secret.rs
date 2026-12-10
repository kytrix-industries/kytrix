use std::{fmt, future::Future, pin::Pin, sync::Arc};

use ahash::AHashMap;
use parking_lot::RwLock;
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use zeroize::Zeroizing;

use crate::error::SecretError;

pub const MAX_SECRET_BYTES: usize = 4096;
pub const DEFAULT_KEYRING_SERVICE: &str = "xyz.kytrix.desktop";

pub type SecretFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SecretError>> + Send + 'a>>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum SecretKey {
    KytrixOAuth,
    ProxyPassword(SmolStr),
    VenueCredential { venue: SmolStr, slot: SmolStr },
}

impl SecretKey {
    pub fn storage_key(&self) -> SmolStr {
        match self {
            Self::KytrixOAuth => SmolStr::new_static("oauth"),
            Self::ProxyPassword(name) => format_smolstr!("proxy:{name}"),
            Self::VenueCredential { venue, slot } => format_smolstr!("venue:{venue}:{slot}"),
        }
    }
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>>;
    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()>;
    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()>;
}

#[derive(Default)]
pub struct InMemorySecretStore {
    entries: RwLock<AHashMap<SmolStr, Zeroizing<String>>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for InMemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.entries.read().len();
        f.debug_struct("InMemorySecretStore")
            .field("count", &count)
            .finish()
    }
}

impl SecretStore for InMemorySecretStore {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        let storage_key = key.storage_key();
        let value = self.entries.read().get(&storage_key).cloned();
        Box::pin(async move { Ok(value) })
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        let storage_key = key.storage_key();
        let result = validate_secret_size(value.as_str()).map(|()| {
            self.entries.write().insert(storage_key, value);
        });
        Box::pin(async move { result })
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        let storage_key = key.storage_key();
        self.entries.write().remove(&storage_key);
        Box::pin(async move { Ok(()) })
    }
}

pub trait KeyringBackend: Send + Sync + 'static {
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>, SecretError>;
    fn set(
        &self,
        service: &str,
        account: &str,
        secret: Zeroizing<String>,
    ) -> Result<(), SecretError>;
    fn delete(&self, service: &str, account: &str) -> Result<(), SecretError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OsKeyringBackend;

impl KeyringBackend for OsKeyringBackend {
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        let entry = keyring::Entry::new(service, account).map_err(map_keyring_error)?;
        map_get_result(entry.get_password())
    }

    fn set(
        &self,
        service: &str,
        account: &str,
        secret: Zeroizing<String>,
    ) -> Result<(), SecretError> {
        let entry = keyring::Entry::new(service, account).map_err(map_keyring_error)?;
        entry
            .set_password(secret.as_str())
            .map_err(map_keyring_error)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), SecretError> {
        let entry = keyring::Entry::new(service, account).map_err(map_keyring_error)?;
        map_delete_result(entry.delete_credential())
    }
}

pub struct KeyringSecretStore<B: KeyringBackend = OsKeyringBackend> {
    backend: Arc<B>,
    service: SmolStr,
    handle: Handle,
}

impl KeyringSecretStore<OsKeyringBackend> {
    pub fn new(handle: Handle) -> Self {
        Self::with_service(handle, SmolStr::new_static(DEFAULT_KEYRING_SERVICE))
    }

    pub fn with_service(handle: Handle, service: impl Into<SmolStr>) -> Self {
        Self::with_backend(handle, Arc::new(OsKeyringBackend), service)
    }
}

impl<B: KeyringBackend> KeyringSecretStore<B> {
    pub fn with_backend(handle: Handle, backend: Arc<B>, service: impl Into<SmolStr>) -> Self {
        Self {
            backend,
            service: service.into(),
            handle,
        }
    }

    pub fn service(&self) -> &str {
        self.service.as_str()
    }
}

impl<B: KeyringBackend> fmt::Debug for KeyringSecretStore<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringSecretStore")
            .field("service", &self.service)
            .finish()
    }
}

impl<B: KeyringBackend> SecretStore for KeyringSecretStore<B> {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let account = key.storage_key();
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .spawn_blocking(move || backend.get(&service, &account))
                .await?
        })
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let account = key.storage_key();
        let handle = self.handle.clone();
        Box::pin(async move {
            validate_secret_size(value.as_str())?;
            handle
                .spawn_blocking(move || backend.set(&service, &account, value))
                .await?
        })
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let account = key.storage_key();
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .spawn_blocking(move || backend.delete(&service, &account))
                .await?
        })
    }
}

fn validate_secret_size(secret: &str) -> Result<(), SecretError> {
    let actual = secret.len();
    if actual > MAX_SECRET_BYTES {
        return Err(SecretError::TooLarge {
            actual,
            limit: MAX_SECRET_BYTES,
        });
    }
    Ok(())
}

pub(crate) fn map_keyring_error(err: keyring::Error) -> SecretError {
    match err {
        keyring::Error::NoStorageAccess(source) => SecretError::Unavailable {
            reason: SmolStr::new(source.to_string()),
        },
        keyring::Error::NoDefaultStore => SecretError::Unavailable {
            reason: SmolStr::new_static("no default credential store"),
        },
        other => SecretError::Io {
            reason: SmolStr::new(other.to_string()),
        },
    }
}

pub(crate) fn map_get_result(
    result: keyring::Result<String>,
) -> Result<Option<Zeroizing<String>>, SecretError> {
    match result {
        Ok(secret) => Ok(Some(Zeroizing::new(secret))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(map_keyring_error(err)),
    }
}

pub(crate) fn map_delete_result(result: keyring::Result<()>) -> Result<(), SecretError> {
    match result {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(map_keyring_error(err)),
    }
}
