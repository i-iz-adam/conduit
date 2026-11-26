//! Secret storage. Secrets live only in the OS keyring (Windows Credential Manager, macOS Keychain,
//! Linux Secret Service) and are looked up by `keyring_key`. Nothing here is ever returned to the WebView.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("keyring: {0}")]
    Keyring(String),
}

pub trait Vault: Send + Sync {
    fn set(&self, key: &str, secret: &str) -> Result<(), VaultError>;
    fn get(&self, key: &str) -> Result<Option<String>, VaultError>;
    /// Deleting a key that does not exist is not an error.
    fn delete(&self, key: &str) -> Result<(), VaultError>;
    fn exists(&self, key: &str) -> bool {
        matches!(self.get(key), Ok(Some(_)))
    }
}

/// The real vault. `service` is profile-scoped so a `CONDUIT_PROFILE=dev` preview build can never
/// read the main profile's keys.
pub struct KeyringVault {
    service: String,
}

impl KeyringVault {
    pub fn new(profile: &str) -> Self {
        let service = if profile == "default" { "conduit".to_string() } else { format!("conduit-{profile}") };
        Self { service }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry, VaultError> {
        keyring::Entry::new(&self.service, key).map_err(|e| VaultError::Keyring(e.to_string()))
    }
}

impl Vault for KeyringVault {
    fn set(&self, key: &str, secret: &str) -> Result<(), VaultError> {
        self.entry(key)?.set_password(secret).map_err(|e| VaultError::Keyring(e.to_string()))
    }

    fn get(&self, key: &str) -> Result<Option<String>, VaultError> {
        match self.entry(key)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(VaultError::Keyring(e.to_string())),
        }
    }

    fn delete(&self, key: &str) -> Result<(), VaultError> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(VaultError::Keyring(e.to_string())),
        }
    }
}

/// In-memory vault for tests.
#[derive(Default)]
pub struct MemoryVault(Mutex<HashMap<String, String>>);

impl Vault for MemoryVault {
    fn set(&self, key: &str, secret: &str) -> Result<(), VaultError> {
        self.0.lock().unwrap().insert(key.into(), secret.into());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<String>, VaultError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> Result<(), VaultError> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_vault_roundtrip_and_idempotent_delete() {
        let v = MemoryVault::default();
        assert!(!v.exists("k"));
        v.set("k", "secret").unwrap();
        assert_eq!(v.get("k").unwrap().as_deref(), Some("secret"));
        v.set("k", "newer").unwrap();
        assert_eq!(v.get("k").unwrap().as_deref(), Some("newer"));
        v.delete("k").unwrap();
        v.delete("k").unwrap();
        assert!(!v.exists("k"));
    }

    #[test]
    fn service_name_is_profile_scoped() {
        assert_eq!(KeyringVault::new("default").service, "conduit");
        assert_eq!(KeyringVault::new("dev").service, "conduit-dev");
    }
}
