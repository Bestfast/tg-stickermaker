//! Everything the handlers share, injected into the dispatcher as one
//! dependency.

use std::sync::Arc;

use anyhow::Result;

use crate::{config::Config, db::Db, handlers::trim_callback::PendingTrims, perms::AdminCache};

pub struct AppState {
    pub config: Config,
    pub db: Db,
    pub admins: AdminCache,
    pub pending: PendingTrims,
}

impl AppState {
    pub fn new(config: Config) -> Result<Arc<Self>> {
        let db = Db::open(&config.db_path)?;
        Ok(Arc::new(Self {
            config,
            db,
            admins: AdminCache::new(),
            pending: PendingTrims::default(),
        }))
    }
}
