//! The environment registry (design §10.1).

use crate::core::location::EnvId;
use crate::env::{EnvHandle, EnvResolver};

/// Holds the environments vied uses. M0 has only the local machine; SSH hosts and containers
/// are created on demand from M7.
#[derive(Debug, Clone)]
pub struct EnvRegistry {
    local: EnvHandle,
}

impl EnvRegistry {
    /// Creates a registry with the local environment.
    #[must_use]
    pub fn new(local: EnvHandle) -> Self {
        Self { local }
    }

    /// Returns the local environment.
    #[must_use]
    pub fn local(&self) -> &EnvHandle {
        &self.local
    }
}

impl EnvResolver for EnvRegistry {
    fn resolve(&self, id: EnvId) -> Option<EnvHandle> {
        match id {
            EnvId::Local => Some(self.local.clone()),
        }
    }
}
