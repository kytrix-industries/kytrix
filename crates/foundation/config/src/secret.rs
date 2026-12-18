use std::{fmt, future::Future, pin::Pin, sync::Arc};

use ahash::AHashMap;
use parking_lot::RwLock;
use platform_keyring::{api::Keyring, error::KeyringError, native::NativeKeyring};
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

pub struct KeyringSecretStore<B: Keyring = NativeKeyring> {
    backend: Arc<B>,
    service: SmolStr,
    handle: Handle,
}

impl KeyringSecretStore<NativeKeyring> {
    pub fn new(handle: Handle) -> Self {
        Self::with_service(handle, SmolStr::new_static(DEFAULT_KEYRING_SERVICE))
    }

    pub fn with_service(handle: Handle, service: impl Into<SmolStr>) -> Self {
        Self::with_backend(handle, Arc::new(NativeKeyring::default()), service)
    }
}

impl<B: Keyring> KeyringSecretStore<B> {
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

impl<B: Keyring> fmt::Debug for KeyringSecretStore<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringSecretStore")
            .field("service", &self.service)
            .finish()
    }
}

impl<B: Keyring> SecretStore for KeyringSecretStore<B> {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let account = key.storage_key();
        let handle = self.handle.clone();
        Box::pin(async move {
            let value = handle
                .spawn_blocking(move || backend.get(&service, &account))
                .await??;
            Ok(value)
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
                .await??;
            Ok(())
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
                .await??;
            Ok(())
        })
    }
}

impl From<KeyringError> for SecretError {
    fn from(err: KeyringError) -> Self {
        match err {
            KeyringError::Unavailable(reason) => Self::Unavailable { reason },
            KeyringError::Io(reason) => Self::Io { reason },
        }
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
