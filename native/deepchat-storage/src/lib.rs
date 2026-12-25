//! DeepChat Wave 2 unified encrypted storage, FTS5, exact vector scan, and StorageProxy crate.
//!
//! Enforces the Single-Writer invariant: Rust is the sole opener and writer of all SQLite/SQLCipher
//! databases and vector tables. Unmigrated Node domains during Waves 2–4 route all DB operations
//! through `StorageProxyServer`.

pub mod backup;
pub mod connection;
pub mod duckdb_importer;
pub mod fts;
pub mod proxy_rpc;
pub mod schema_compat;
pub mod security;
pub mod vector_store;

use crate::connection::StorageRegistry;
use crate::proxy_rpc::StorageProxyServer;
use crate::security::DatabaseSecurityManager;
use std::path::PathBuf;
use std::sync::Arc;

/// Top-level unified storage runtime owned by `ext/deepchat-native` and `deepchat-core`.
pub struct StorageRuntime {
    pub user_data_dir: PathBuf,
    pub registry: Arc<StorageRegistry>,
    pub security: Arc<DatabaseSecurityManager>,
    pub proxy: Option<StorageProxyServer>,
}

impl StorageRuntime {
    /// Starts StorageRuntime with the loopback `StorageProxyServer` (for legacy Node bridge tests).
    pub fn start(user_data_dir: PathBuf) -> Result<Self, String> {
        let registry = Arc::new(StorageRegistry::new());
        let security = Arc::new(DatabaseSecurityManager::new(
            user_data_dir.clone(),
            Arc::clone(&registry),
        ));
        let proxy = StorageProxyServer::start(
            user_data_dir.clone(),
            Arc::clone(&registry),
            Arc::clone(&security),
        )?;
        Ok(Self {
            user_data_dir,
            registry,
            security,
            proxy: Some(proxy),
        })
    }

    /// Starts pure in-process Rust StorageRuntime (Wave 5终态 — zero loopback TCP proxy, zero Node!).
    pub fn start_in_process(user_data_dir: PathBuf) -> Result<Self, String> {
        let registry = Arc::new(StorageRegistry::new());
        let security = Arc::new(DatabaseSecurityManager::new(
            user_data_dir.clone(),
            Arc::clone(&registry),
        ));
        Ok(Self {
            user_data_dir,
            registry,
            security,
            proxy: None,
        })
    }

    pub fn shutdown(&self) {
        if let Some(proxy) = &self.proxy {
            proxy.shutdown();
        }
        self.registry.close_all();
    }
}
