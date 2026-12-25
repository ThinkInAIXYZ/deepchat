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

/// Top-level unified storage runtime owned by `ext/deepchat-native` and later `deepchat-core`.
pub struct StorageRuntime {
    pub user_data_dir: PathBuf,
    pub registry: Arc<StorageRegistry>,
    pub security: Arc<DatabaseSecurityManager>,
    pub proxy: StorageProxyServer,
}

impl StorageRuntime {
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
            proxy,
        })
    }

    pub fn shutdown(&self) {
        self.proxy.shutdown();
        self.registry.close_all();
    }
}
