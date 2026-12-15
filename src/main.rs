//! Binaire unique du prototype : services centraux (HTTP), serveur de région
//! (QUIC) et simulation hors ligne, dans le même processus.

use std::{
    collections::HashSet,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use terrava::{AppState, api, clock::GameClock, db::Db, net, region, worker};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,terrava=debug".into()),
        )
        .init();
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("fournisseur crypto déjà installé");

    let http_addr: SocketAddr = env_or("TERRAVA_HTTP", "0.0.0.0:8080").parse()?;
    let quic_addr: SocketAddr = env_or("TERRAVA_QUIC", "0.0.0.0:4433").parse()?;
    let db_path = PathBuf::from(env_or("TERRAVA_DB", "data/terrava.db"));
    let cert_path = PathBuf::from(env_or("TERRAVA_CERT", "data/cert.der"));
    let accel: f64 = env_or("TERRAVA_TIME_ACCEL", "360").parse()?;

    let db = Db::open(&db_path)?;
    let clock = GameClock::new(accel, db.latest_time()?);
    let state = AppState {
        db,
        clock,
        active_parcels: Arc::new(Mutex::new(HashSet::new())),
    };

    // Serveur de région (QUIC).
    let endpoint = quinn::Endpoint::server(net::server_config(&cert_path)?, quic_addr)?;
    tracing::info!(%quic_addr, cert = %cert_path.display(), "serveur de région QUIC");
    tokio::spawn(region::run(state.clone(), endpoint));

    // Simulation hors ligne.
    tokio::spawn(worker::run(state.clone(), Duration::from_secs(2)));

    // Services centraux (HTTP).
    let listener = tokio::net::TcpListener::bind(http_addr).await?;
    tracing::info!(%http_addr, accel, "API HTTP (1 s réelle = {} s de jeu)", accel);
    axum::serve(listener, api::router(state)).await?;
    Ok(())
}
