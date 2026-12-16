//! Terrava : prototype de monde virtuel persistant.
//!
//! Tout tourne dans un seul binaire, mais chaque module correspond à un
//! futur service séparable (voir README.md).

pub mod api;
pub mod cadastre;
pub mod clock;
pub mod db;
pub mod net;
pub mod offline;
pub mod protocol;
pub mod region;
pub mod terraform;
pub mod terrain;
pub mod worker;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

/// État partagé entre les « services » du binaire unique.
#[derive(Clone)]
pub struct AppState {
    pub db: db::Db,
    pub clock: clock::GameClock,
    /// Parcelles actuellement chargées par un serveur de région.
    pub active_parcels: Arc<Mutex<HashSet<i64>>>,
}
