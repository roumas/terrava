//! Réseau du client 3D.
//!
//! Bevy tourne dans le fil principal ; le réseau (HTTP + QUIC) tourne dans un
//! fil séparé avec son propre runtime tokio. Les deux côtés se parlent par
//! des canaux : `NetCmd` vers le réseau, `NetEvent` vers le jeu.

use std::{path::PathBuf, sync::mpsc as std_mpsc, time::Duration};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use terrava::{
    net,
    protocol::{Account, ClientMsg, Parcel, ParcelView, ServerMsg},
};
use tokio::sync::mpsc;

/// Ce que le jeu demande au réseau.
#[derive(Debug)]
pub enum NetCmd {
    /// Message temps réel pour le serveur de région.
    Region(ClientMsg),
    /// Louer une parcelle (API HTTP).
    Claim(i64),
}

/// Ce que le réseau signale au jeu.
#[derive(Debug)]
pub enum NetEvent {
    LoggedIn(Account),
    Account(Account),
    Parcels(Vec<Parcel>),
    ParcelView(ParcelView),
    Server(ServerMsg),
    Info(String),
    /// Erreur fatale : la connexion est perdue.
    Fatal(String),
}

pub struct Config {
    pub name: String,
    pub api: String,
    pub quic: String,
    pub cert: PathBuf,
}

impl Config {
    pub fn from_env(name: String) -> Self {
        let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        Config {
            name,
            api: env("TERRAVA_API", "http://127.0.0.1:8080"),
            quic: env("TERRAVA_QUIC", "127.0.0.1:4433"),
            cert: PathBuf::from(env("TERRAVA_CERT", "data/cert.der")),
        }
    }
}

/// Lance le fil réseau. Retourne l'émetteur de commandes et le récepteur
/// d'événements.
pub fn spawn(cfg: Config) -> (mpsc::UnboundedSender<NetCmd>, std_mpsc::Receiver<NetEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = std_mpsc::channel();
    std::thread::Builder::new()
        .name("terrava-net".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("runtime tokio");
            let ev = ev_tx.clone();
            if let Err(e) = rt.block_on(run(cfg, cmd_rx, ev_tx)) {
                let _ = ev.send(NetEvent::Fatal(format!("{e:#}")));
            }
        })
        .expect("fil réseau");
    (cmd_tx, ev_rx)
}

struct Api {
    http: reqwest::Client,
    base: String,
}

impl Api {
    async fn post<T: serde::de::DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        let resp = self
            .http
            .post(format!("{}{path}", self.base))
            .json(&body)
            .send()
            .await
            .with_context(|| format!("le serveur ne répond pas sur {}", self.base))?;
        Self::decode(resp).await
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let resp = self
            .http
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .with_context(|| format!("le serveur ne répond pas sur {}", self.base))?;
        Self::decode(resp).await
    }

    async fn decode<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
        if !resp.status().is_success() {
            let status = resp.status();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let msg = body["error"].as_str().unwrap_or("erreur inconnue");
            bail!("{msg} ({status})");
        }
        Ok(resp.json().await?)
    }
}

async fn run(
    cfg: Config,
    mut cmds: mpsc::UnboundedReceiver<NetCmd>,
    ev: std_mpsc::Sender<NetEvent>,
) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let api = Api {
        http: reqwest::Client::new(),
        base: cfg.api.clone(),
    };

    // 1. Connexion par nom (le compte est créé s'il n'existe pas).
    let account: Account = api.post("/login", json!({ "name": cfg.name })).await?;
    let account_id = account.id;
    let _ = ev.send(NetEvent::LoggedIn(account));
    let parcels: Vec<Parcel> = api.get("/parcels").await?;
    let _ = ev.send(NetEvent::Parcels(parcels));

    // 2. Connexion temps réel au serveur de région.
    let mut endpoint = quinn::Endpoint::client("0.0.0.0:0".parse()?)?;
    endpoint.set_default_client_config(net::client_config(&cfg.cert).context(
        "certificat du serveur introuvable : lance le client depuis le dossier terrava",
    )?);
    let addr = tokio::net::lookup_host(&cfg.quic)
        .await?
        .next()
        .with_context(|| format!("adresse invalide : {}", cfg.quic))?;
    let conn = endpoint
        .connect(addr, "localhost")?
        .await
        .with_context(|| format!("serveur de région injoignable ({})", cfg.quic))?;
    let (mut send, mut recv) = conn.open_bi().await?;
    net::write_frame(&mut send, &ClientMsg::Hello { account_id }).await?;
    let _ = ev.send(NetEvent::Info(format!(
        "Connecté au serveur de région {}",
        cfg.quic
    )));

    // 3. Lecture du serveur dans une tâche séparée.
    let ev_reader = ev.clone();
    let mut reader = tokio::spawn(async move {
        loop {
            match net::read_frame::<ServerMsg>(&mut recv).await {
                Ok(Some(msg)) => {
                    if ev_reader.send(NetEvent::Server(msg)).is_err() {
                        return Ok(());
                    }
                }
                Ok(None) => bail!("le serveur a fermé la connexion"),
                Err(e) => return Err(e),
            }
        }
    });

    // 4. Boucle principale : commandes du jeu et rafraîchissements.
    let mut refresh = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                // Le jeu est fermé.
                None => break,
                Some(NetCmd::Region(msg)) => net::write_frame(&mut send, &msg).await?,
                Some(NetCmd::Claim(parcel_id)) => {
                    let res: Result<Parcel> = api
                        .post(&format!("/parcels/{parcel_id}/claim"), json!({ "account_id": account_id }))
                        .await;
                    match res {
                        Ok(_) => {
                            let _ = ev.send(NetEvent::Info(format!("Parcelle {parcel_id} louée !")));
                            if let Ok(view) = api.get::<ParcelView>(&format!("/parcels/{parcel_id}")).await {
                                let _ = ev.send(NetEvent::ParcelView(view));
                            }
                        }
                        Err(e) => {
                            let _ = ev.send(NetEvent::Info(format!("Location impossible : {e}")));
                        }
                    }
                    refresh.reset_immediately();
                }
            },
            _ = refresh.tick() => {
                // Cadastre et solde : les autres joueurs louent aussi, et la
                // boutique peut rapporter pendant qu'on se promène.
                if let Ok(parcels) = api.get::<Vec<Parcel>>("/parcels").await {
                    let _ = ev.send(NetEvent::Parcels(parcels));
                }
                if let Ok(acc) = api.get::<Account>(&format!("/accounts/{account_id}")).await {
                    let _ = ev.send(NetEvent::Account(acc));
                }
            }
            res = &mut reader => {
                res??;
                break;
            }
        }
    }
    let _ = send.finish();
    conn.close(0u32.into(), b"au revoir");
    endpoint.wait_idle().await;
    Ok(())
}
