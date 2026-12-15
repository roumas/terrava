//! Types partagés entre le serveur, l'API et les clients.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub coins: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Parcel {
    pub id: i64,
    pub gx: i64,
    pub gy: i64,
    pub owner_id: Option<i64>,
    pub owner_name: Option<String>,
}

/// Boutique automatique posée sur une parcelle.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shop {
    pub parcel_id: i64,
    pub item: String,
    pub price: i64,
    pub stock: i64,
    /// Ventes par heure de jeu.
    pub rate_per_hour: f64,
    /// Fraction d'unité accumulée mais pas encore vendue.
    pub carry: f64,
    /// Instant (temps de jeu) du dernier règlement.
    pub last_settled: i64,
    pub total_sold: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub parcel_id: i64,
    pub author: String,
    pub text: String,
    pub at: i64,
}

/// Résultat d'un rattrapage hors ligne.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Settlement {
    pub elapsed_secs: i64,
    pub units_sold: i64,
    pub revenue: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParcelView {
    pub parcel: Parcel,
    pub shop: Option<Shop>,
    pub messages: Vec<Message>,
    /// Ce qui vient d'être rattrapé pour produire cette vue.
    pub settlement: Option<Settlement>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarState {
    pub account_id: i64,
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub parcel_id: i64,
}

/// Messages envoyés par le client au serveur de région (QUIC).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientMsg {
    Hello {
        account_id: i64,
    },
    /// Vitesse souhaitée en m/s.
    Move {
        vx: f32,
        vy: f32,
    },
    Teleport {
        parcel_id: i64,
    },
    Chat {
        text: String,
    },
}

/// Messages envoyés par le serveur de région au client.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
    Welcome {
        account_id: i64,
        name: String,
        x: f32,
        y: f32,
    },
    Error {
        message: String,
    },
    Snapshot {
        game_time: i64,
        avatars: Vec<AvatarState>,
    },
    /// Envoyé quand l'avatar entre sur une parcelle (chargée à la demande).
    ParcelEntered {
        view: ParcelView,
    },
    Chat {
        from: String,
        text: String,
    },
}
