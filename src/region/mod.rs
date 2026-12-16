//! Serveur de région temps réel.
//!
//! Il simule les avatars présents (ECS bevy_ecs, 20 ticks/s) et ne charge une
//! parcelle que lorsqu'un avatar y entre. Au chargement, la parcelle est
//! « rattrapée » (simulation différée) puis envoyée au client.
//!
//! Réseau : QUIC (quinn). Chaque client ouvre un flux bidirectionnel sur
//! lequel circulent des trames JSON (`ClientMsg` / `ServerMsg`).

pub mod ecs;

use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Result, anyhow};
use bevy_ecs::prelude::*;
use tokio::sync::mpsc;

use crate::{
    AppState, cadastre, net,
    protocol::{AvatarState, ClientMsg, Prim, ServerMsg},
};
use ecs::{Avatar, CurrentParcel, Look, MAX_SPEED, ParcelChanges, Position, Velocity};

const TICK: Duration = Duration::from_millis(50);
const SNAPSHOT_EVERY: u64 = 4; // 5 instantanés par seconde
const LIVE_SETTLE_EVERY: u64 = 100; // règlement des parcelles chargées toutes les 5 s

enum RegionCmd {
    Join {
        conn_id: u64,
        account_id: i64,
        name: String,
        tx: mpsc::UnboundedSender<ServerMsg>,
    },
    Input {
        conn_id: u64,
        msg: ClientMsg,
    },
    Leave {
        conn_id: u64,
    },
}

/// Lance le serveur de région : boucle de simulation + acceptation QUIC.
pub async fn run(state: AppState, endpoint: quinn::Endpoint) -> Result<()> {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    tokio::spawn(simulation_loop(state.clone(), cmd_rx));

    static NEXT_CONN: AtomicU64 = AtomicU64::new(1);
    while let Some(incoming) = endpoint.accept().await {
        let state = state.clone();
        let cmd_tx = cmd_tx.clone();
        let conn_id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            if let Err(e) = handle_connection(state, incoming, conn_id, cmd_tx.clone()).await {
                tracing::warn!(conn_id, "connexion terminée : {e:#}");
            }
            let _ = cmd_tx.send(RegionCmd::Leave { conn_id });
        });
    }
    Ok(())
}

async fn handle_connection(
    state: AppState,
    incoming: quinn::Incoming,
    conn_id: u64,
    cmd_tx: mpsc::UnboundedSender<RegionCmd>,
) -> Result<()> {
    let conn = incoming.await?;
    tracing::info!(conn_id, addr = %conn.remote_address(), "connexion QUIC");
    let (mut send, mut recv) = conn.accept_bi().await?;

    // Poignée de main : le client annonce son compte.
    // (Prototype : pas d'authentification, à remplacer par un jeton signé.)
    let account = match net::read_frame::<ClientMsg>(&mut recv).await? {
        Some(ClientMsg::Hello { account_id }) => state.db.account(account_id)?,
        _ => None,
    };
    let Some(account) = account else {
        net::write_frame(
            &mut send,
            &ServerMsg::Error {
                message: "compte inconnu".into(),
            },
        )
        .await?;
        send.finish()?;
        return Err(anyhow!("poignée de main refusée"));
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMsg>();
    cmd_tx.send(RegionCmd::Join {
        conn_id,
        account_id: account.id,
        name: account.name.clone(),
        tx,
    })?;

    // Écriture : tout ce que la boucle de simulation envoie à ce client.
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if net::write_frame(&mut send, &msg).await.is_err() {
                break;
            }
        }
    });

    // Lecture : entrées du client.
    while let Some(msg) = net::read_frame::<ClientMsg>(&mut recv).await? {
        cmd_tx.send(RegionCmd::Input { conn_id, msg })?;
    }
    writer.abort();
    Ok(())
}

struct Client {
    entity: Entity,
    account_id: i64,
    name: String,
    tx: mpsc::UnboundedSender<ServerMsg>,
}

async fn simulation_loop(state: AppState, mut cmds: mpsc::UnboundedReceiver<RegionCmd>) {
    let (mut world, mut schedule) = ecs::new_world(TICK.as_secs_f32());
    let mut clients: HashMap<u64, Client> = HashMap::new();
    let mut interval = tokio::time::interval(TICK);
    let mut tick: u64 = 0;

    loop {
        tokio::select! {
            Some(cmd) = cmds.recv() => handle_cmd(&state, &mut world, &mut clients, cmd),
            _ = interval.tick() => {
                tick += 1;
                schedule.run(&mut world);
                load_entered_parcels(&state, &mut world, &clients);
                let occupied = unload_empty_parcels(&state, &mut world);
                if tick.is_multiple_of(SNAPSHOT_EVERY) && !clients.is_empty() {
                    send_snapshot(&state, &mut world, &clients);
                }
                if tick.is_multiple_of(LIVE_SETTLE_EVERY) {
                    for id in occupied {
                        if let Err(e) = state.db.settle_parcel(id, state.clock.now()) {
                            tracing::error!("règlement en direct : {e:#}");
                        }
                    }
                }
            }
        }
    }
}

fn handle_cmd(
    state: &AppState,
    world: &mut World,
    clients: &mut HashMap<u64, Client>,
    cmd: RegionCmd,
) {
    match cmd {
        RegionCmd::Join {
            conn_id,
            account_id,
            name,
            tx,
        } => {
            let (x, y) = (cadastre::WORLD_SIZE / 2.0, cadastre::WORLD_SIZE / 2.0);
            let appearance = state.db.appearance(account_id).unwrap_or_default();
            let entity = world
                .spawn((
                    Avatar {
                        conn_id,
                        account_id,
                        name: name.clone(),
                    },
                    Position { x, y },
                    Velocity::default(),
                    CurrentParcel::default(),
                    Look(appearance.clone()),
                ))
                .id();
            let _ = tx.send(ServerMsg::Welcome {
                account_id,
                name: name.clone(),
                x,
                y,
            });
            // Tout ce qui a été construit et modelé dans la région.
            match (state.db.prims(), state.db.terrain_patches()) {
                (Ok(prims), Ok(terrain)) => {
                    let _ = tx.send(ServerMsg::WorldState {
                        prims,
                        terrain,
                        appearance,
                    });
                }
                (Err(e), _) | (_, Err(e)) => tracing::error!("état de la région : {e:#}"),
            }
            tracing::info!(conn_id, %name, "avatar entré dans la région");
            clients.insert(
                conn_id,
                Client {
                    entity,
                    account_id,
                    name,
                    tx,
                },
            );
        }
        RegionCmd::Leave { conn_id } => {
            if let Some(c) = clients.remove(&conn_id) {
                world.despawn(c.entity);
                tracing::info!(conn_id, name = %c.name, "avatar parti");
            }
        }
        RegionCmd::Input { conn_id, msg } => {
            let Some(client) = clients.get(&conn_id) else {
                return;
            };
            match msg {
                ClientMsg::Move { vx, vy } => {
                    let speed = (vx * vx + vy * vy).sqrt();
                    let k = if speed > MAX_SPEED {
                        MAX_SPEED / speed
                    } else {
                        1.0
                    };
                    if let Some(mut v) = world.get_mut::<Velocity>(client.entity) {
                        *v = Velocity {
                            x: vx * k,
                            y: vy * k,
                        };
                    }
                }
                ClientMsg::Teleport { parcel_id }
                    if (1..=cadastre::GRID * cadastre::GRID).contains(&parcel_id) =>
                {
                    let (x, y) = cadastre::parcel_center(parcel_id);
                    if let Some(mut p) = world.get_mut::<Position>(client.entity) {
                        *p = Position { x, y };
                    }
                }
                ClientMsg::Chat { text } => {
                    let text: String = text.chars().take(500).collect();
                    for c in clients.values() {
                        let _ = c.tx.send(ServerMsg::Chat {
                            from: client.name.clone(),
                            text: text.clone(),
                        });
                    }
                }
                ClientMsg::CreatePrim {
                    shape,
                    pos,
                    rot,
                    scale,
                    color,
                } => {
                    let prim = Prim {
                        id: 0,
                        parcel_id: 0,
                        owner_id: client.account_id,
                        shape,
                        pos,
                        rot,
                        scale,
                        color,
                    };
                    match state.db.create_prim(client.account_id, prim) {
                        Ok(prim) => broadcast(clients, ServerMsg::PrimUpdated { prim }),
                        Err(e) => refuse(client, e),
                    }
                }
                ClientMsg::UpdatePrim { prim } => {
                    let id = prim.id;
                    match state.db.update_prim(client.account_id, prim) {
                        Ok(prim) => broadcast(clients, ServerMsg::PrimUpdated { prim }),
                        Err(e) => {
                            refuse(client, e);
                            // Le client avait déjà bougé l'objet chez lui : on
                            // lui renvoie la version qui fait foi.
                            if let Ok(Some(prim)) = state.db.prim_by_id(id) {
                                let _ = client.tx.send(ServerMsg::PrimUpdated { prim });
                            }
                        }
                    }
                }
                ClientMsg::DeletePrim { id } => match state.db.delete_prim(client.account_id, id) {
                    Ok(()) => broadcast(clients, ServerMsg::PrimDeleted { id }),
                    Err(e) => refuse(client, e),
                },
                ClientMsg::Terraform { tool, x, y, radius } => {
                    match state.db.terraform(client.account_id, tool, x, y, radius) {
                        Ok(Some(patch)) => broadcast(clients, ServerMsg::Terrain { patch }),
                        Ok(None) => {}
                        Err(e) => refuse(client, e),
                    }
                }
                ClientMsg::SetAppearance { appearance } => {
                    match state.db.set_appearance(client.account_id, appearance) {
                        // Les autres la verront dans le prochain instantané.
                        Ok(a) => {
                            if let Some(mut look) = world.get_mut::<Look>(client.entity) {
                                look.0 = a;
                            }
                        }
                        Err(e) => refuse(client, e),
                    }
                }
                ClientMsg::Hello { .. } | ClientMsg::Teleport { .. } => {
                    let _ = client.tx.send(ServerMsg::Error {
                        message: "commande invalide".into(),
                    });
                }
            }
        }
    }
}

fn broadcast(clients: &HashMap<u64, Client>, msg: ServerMsg) {
    for c in clients.values() {
        let _ = c.tx.send(msg.clone());
    }
}

fn refuse(client: &Client, e: anyhow::Error) {
    let _ = client.tx.send(ServerMsg::Error {
        message: e.to_string(),
    });
}

/// Charge à la demande les parcelles dans lesquelles des avatars viennent
/// d'entrer : rattrapage hors ligne, puis envoi de la vue au client.
fn load_entered_parcels(state: &AppState, world: &mut World, clients: &HashMap<u64, Client>) {
    let changes = std::mem::take(&mut world.resource_mut::<ParcelChanges>().0);
    for (conn_id, parcel_id) in changes {
        let newly_loaded = state.active_parcels.lock().unwrap().insert(parcel_id);
        if newly_loaded {
            tracing::debug!(parcel_id, "parcelle chargée");
        }
        match state.db.parcel_view(parcel_id, state.clock.now()) {
            Ok(Some(view)) => {
                if let Some(c) = clients.get(&conn_id) {
                    let _ = c.tx.send(ServerMsg::ParcelEntered { view });
                }
            }
            Ok(None) => {}
            Err(e) => tracing::error!("chargement de la parcelle {parcel_id} : {e:#}"),
        }
    }
}

/// Décharge les parcelles vides : elles repassent sous la responsabilité de la
/// simulation hors ligne. Retourne les parcelles encore occupées.
fn unload_empty_parcels(state: &AppState, world: &mut World) -> HashSet<i64> {
    let occupied: HashSet<i64> = world
        .query::<&CurrentParcel>()
        .iter(world)
        .map(|p| p.0)
        .collect();
    let mut active = state.active_parcels.lock().unwrap();
    let to_unload: Vec<i64> = active.difference(&occupied).copied().collect();
    for id in to_unload {
        active.remove(&id);
        // Dernier règlement « en direct » avant de passer hors ligne.
        let _ = state.db.settle_parcel(id, state.clock.now());
        tracing::debug!(parcel_id = id, "parcelle déchargée");
    }
    occupied
}

fn send_snapshot(state: &AppState, world: &mut World, clients: &HashMap<u64, Client>) {
    let avatars: Vec<AvatarState> = world
        .query::<(&Avatar, &Position, &CurrentParcel, &Look)>()
        .iter(world)
        .map(|(a, p, c, look)| AvatarState {
            account_id: a.account_id,
            name: a.name.clone(),
            x: p.x,
            y: p.y,
            parcel_id: c.0,
            appearance: look.0.clone(),
        })
        .collect();
    let msg = ServerMsg::Snapshot {
        game_time: state.clock.now(),
        avatars,
    };
    for c in clients.values() {
        let _ = c.tx.send(msg.clone());
    }
}
