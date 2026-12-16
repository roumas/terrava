//! Client de test en ligne de commande.
//!
//! Scénario : Alice loue une parcelle et y ouvre une boutique automatique, puis
//! se déconnecte. Bob lui laisse un message. On attend un peu (une heure de
//! jeu avec l'accélération par défaut), on constate qu'Alice a gagné de
//! l'argent sans être connectée, puis Bob se connecte en QUIC au serveur de
//! région et se téléporte sur la parcelle d'Alice.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use terrava::{
    net,
    protocol::{Account, ClientMsg, Parcel, ParcelView, ServerMsg},
};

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
            .await?;
        Self::decode(resp).await
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let resp = self.http.get(format!("{}{path}", self.base)).send().await?;
        Self::decode(resp).await
    }

    async fn decode<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
        if !resp.status().is_success() {
            bail!("{} : {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }
}

fn print_view(v: &ParcelView) {
    let p = &v.parcel;
    println!(
        "   Parcelle {} ({}, {}) — locataire : {}",
        p.id,
        p.gx,
        p.gy,
        p.owner_name.as_deref().unwrap_or("personne")
    );
    if let Some(s) = &v.settlement {
        println!(
            "   Rattrapage : {} min de jeu, {} vente(s), +{} pièces",
            s.elapsed_secs / 60,
            s.units_sold,
            s.revenue
        );
    }
    if let Some(shop) = &v.shop {
        println!(
            "   Boutique : {} à {} pièces, stock {}, {} vendu(s) au total",
            shop.item, shop.price, shop.stock, shop.total_sold
        );
    }
    for m in &v.messages {
        println!("   Message de {} : « {} »", m.author, m.text);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("fournisseur crypto");
    let api = Api {
        http: reqwest::Client::new(),
        base: std::env::var("TERRAVA_API").unwrap_or_else(|_| "http://127.0.0.1:8080".into()),
    };
    let quic_addr = std::env::var("TERRAVA_QUIC").unwrap_or_else(|_| "127.0.0.1:4433".into());
    let cert =
        PathBuf::from(std::env::var("TERRAVA_CERT").unwrap_or_else(|_| "data/cert.der".into()));
    let wait: u64 = std::env::var("TERRAVA_WAIT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);

    // Noms uniques pour pouvoir relancer le scénario.
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        % 100_000;
    let alice: Account = api
        .post("/accounts", json!({ "name": format!("Alice{suffix}") }))
        .await?;
    let bob: Account = api
        .post("/accounts", json!({ "name": format!("Bob{suffix}") }))
        .await?;
    println!(
        "1. Comptes créés : {} ({} pièces) et {}",
        alice.name, alice.coins, bob.name
    );

    let parcels: Vec<Parcel> = api.get("/parcels").await?;
    let free = parcels
        .iter()
        .find(|p| p.owner_id.is_none())
        .context("plus de parcelle libre")?;
    let parcel: Parcel = api
        .post(
            &format!("/parcels/{}/claim", free.id),
            json!({ "account_id": alice.id }),
        )
        .await?;
    println!(
        "2. {} loue la parcelle {} ({}, {})",
        alice.name, parcel.id, parcel.gx, parcel.gy
    );

    let _: Value = api
        .post(
            &format!("/parcels/{}/shop", parcel.id),
            json!({ "account_id": alice.id, "item": "pomme", "price": 5, "stock": 500, "rate_per_hour": 60.0 }),
        )
        .await?;
    println!("3. Boutique automatique ouverte : pommes à 5 pièces, ~60 ventes par heure de jeu");

    let _: Value = api
        .post(
            &format!("/parcels/{}/messages", parcel.id),
            json!({ "account_id": bob.id, "text": "Salut voisine, belles pommes !" }),
        )
        .await?;
    println!("4. {} laisse un message sur la parcelle", bob.name);

    let time: Value = api.get("/time").await?;
    println!(
        "5. Alice est hors ligne. Attente de {wait} s réelles (accélération ×{})…",
        time["accel"]
    );
    tokio::time::sleep(Duration::from_secs(wait)).await;

    let alice_after: Account = api.get(&format!("/accounts/{}", alice.id)).await?;
    println!(
        "6. Solde d'Alice : {} → {} pièces, sans s'être connectée",
        alice.coins - 100,
        alice_after.coins
    );

    // Connexion temps réel au serveur de région.
    println!(
        "7. {} se connecte au serveur de région en QUIC ({quic_addr})",
        bob.name
    );
    let mut endpoint = quinn::Endpoint::client("0.0.0.0:0".parse()?)?;
    endpoint.set_default_client_config(net::client_config(&cert)?);
    let conn = endpoint.connect(quic_addr.parse()?, "localhost")?.await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    net::write_frame(&mut send, &ClientMsg::Hello { account_id: bob.id }).await?;
    net::write_frame(
        &mut send,
        &ClientMsg::Teleport {
            parcel_id: parcel.id,
        },
    )
    .await?;
    net::write_frame(&mut send, &ClientMsg::Move { vx: 3.0, vy: 0.0 }).await?;
    net::write_frame(
        &mut send,
        &ClientMsg::Chat {
            text: "Bonjour la région !".into(),
        },
    )
    .await?;

    let mut snapshots = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while snapshots < 3 {
        let msg = tokio::time::timeout_at(deadline, net::read_frame::<ServerMsg>(&mut recv))
            .await
            .context("pas de réponse du serveur")??;
        match msg {
            Some(ServerMsg::Welcome { name, x, y, .. }) => {
                println!("   Bienvenue {name}, apparition en ({x:.0}, {y:.0})")
            }
            Some(ServerMsg::ParcelEntered { view }) => {
                println!("   → entrée sur une parcelle (chargée à la demande) :");
                print_view(&view);
            }
            Some(ServerMsg::Snapshot { avatars, .. }) => {
                snapshots += 1;
                for a in avatars.iter().filter(|a| a.account_id == bob.id) {
                    println!(
                        "   Instantané : {} en ({:.1}, {:.1}), parcelle {}",
                        a.name, a.x, a.y, a.parcel_id
                    );
                }
            }
            Some(ServerMsg::Chat { from, text }) => println!("   [chat] {from} : {text}"),
            Some(ServerMsg::Error { message }) => bail!("erreur serveur : {message}"),
            // Constructions, relief : sans intérêt pour ce scénario.
            Some(_) => {}
            None => bail!("le serveur a fermé le flux"),
        }
    }
    send.finish()?;
    conn.close(0u32.into(), b"au revoir");
    endpoint.wait_idle().await;
    println!("8. Déconnexion. Scénario terminé.");
    Ok(())
}
