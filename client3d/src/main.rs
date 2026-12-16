//! Terrava 3D : premier client graphique (Bevy).
//!
//! Il se connecte à l'API HTTP (compte, cadastre) et au serveur de région en
//! QUIC (temps réel), affiche le terrain découpé en parcelles, les maisons et
//! boutiques, et les avatars de tous les joueurs connectés.
//!
//! Lancement : `cargo run -p terrava-3d -- MonNom`
//!
//! Le serveur fait autorité : le client envoie seulement la vitesse voulue,
//! et corrige en douceur sa position avec les instantanés reçus (5 par
//! seconde).

mod editor;
mod net;

use std::{
    collections::{HashMap, VecDeque},
    f32::consts::{FRAC_PI_2, PI},
    sync::{Mutex, mpsc as std_mpsc},
};

use bevy::{
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::MouseWheel,
    },
    prelude::*,
};
use terrava::{
    cadastre::{self, GRID, PARCEL_SIZE, WORLD_SIZE},
    protocol::{Account, Appearance, ClientMsg, Parcel, ParcelView, ServerMsg},
};
use tokio::sync::mpsc;

use net::{NetCmd, NetEvent};

const WALK_SPEED: f32 = 5.0;
const RUN_SPEED: f32 = 10.0;
const AVATAR_HEIGHT: f32 = 1.8;
const LABEL_MAX_DIST: f32 = 150.0;
const MIN_ZOOM: f32 = 2.0;
const MAX_ZOOM: f32 = 120.0;

fn main() {
    let name = std::env::args()
        .nth(1)
        .unwrap_or_else(|| std::env::var("USERNAME").unwrap_or_else(|_| "Visiteur".into()));
    let (tx, rx) = net::spawn(net::Config::from_env(name.clone()));

    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: format!("Terrava — {name}"),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(ClearColor(Color::srgb(0.62, 0.80, 0.95)))
        .insert_resource(GlobalAmbientLight {
            color: Color::WHITE,
            brightness: 400.0,
            ..default()
        })
        .insert_resource(Net {
            tx,
            rx: Mutex::new(rx),
        })
        .insert_resource(Game::default())
        .insert_resource(CameraRig {
            yaw: 0.0,
            pitch: 0.45,
            distance: 14.0,
            focus: None,
        })
        .add_plugins(editor::EditorPlugin)
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                receive_net,
                keyboard,
                zoom,
                move_avatars,
                camera_follow,
                place_labels,
                update_hud,
            )
                .chain(),
        )
        .run();
}

// ---------------------------------------------------------------------------
// Ressources et composants
// ---------------------------------------------------------------------------

#[derive(Resource)]
struct Net {
    tx: mpsc::UnboundedSender<NetCmd>,
    rx: Mutex<std_mpsc::Receiver<NetEvent>>,
}

impl Net {
    fn send(&self, cmd: NetCmd) {
        let _ = self.tx.send(cmd);
    }
}

#[derive(Resource, Default)]
struct Game {
    me: Option<Account>,
    parcels: HashMap<i64, Parcel>,
    view: Option<ParcelView>,
    game_time: i64,
    current_parcel: i64,
    log: VecDeque<String>,
    /// Texte en cours de saisie (Entrée pour ouvrir le chat).
    chat: Option<String>,
    /// Vitesse demandée au serveur (x, y du monde).
    velocity: Vec2,
    last_move_sent: f32,
    fatal: Option<String>,
}

impl Game {
    fn log(&mut self, line: impl Into<String>) {
        self.log.push_back(line.into());
        while self.log.len() > 8 {
            self.log.pop_front();
        }
    }

    fn my_id(&self) -> Option<i64> {
        self.me.as_ref().map(|a| a.id)
    }
}

#[derive(Resource)]
struct CameraRig {
    yaw: f32,
    pitch: f32,
    distance: f32,
    /// Point visé par la caméra à la place de l'avatar (touche F).
    focus: Option<Vec3>,
}

#[derive(Resource)]
struct Assets3d {
    free: Handle<StandardMaterial>,
    mine: Handle<StandardMaterial>,
    taken: Handle<StandardMaterial>,
    wall: Handle<Mesh>,
    roof: Handle<Mesh>,
    wall_mat: Handle<StandardMaterial>,
    roof_mat: Handle<StandardMaterial>,
    counter: Handle<Mesh>,
    counter_mat: Handle<StandardMaterial>,
    awning: Handle<Mesh>,
    awning_mat: Handle<StandardMaterial>,
    apple: Handle<Mesh>,
    apple_mat: Handle<StandardMaterial>,
}

/// Une tuile de terrain par parcelle, plus ce qui est construit dessus.
#[derive(Resource, Default)]
struct World3d {
    tiles: HashMap<i64, Entity>,
    houses: HashMap<i64, Entity>,
    shops: HashMap<i64, Entity>,
    avatars: HashMap<i64, Entity>,
    /// Étiquette de nom de chaque avatar (entité d'interface séparée).
    avatar_labels: HashMap<i64, Entity>,
}

#[derive(Component)]
struct Avatar {
    is_me: bool,
    /// Dernière position donnée par le serveur (x, y du monde).
    server: Vec2,
    /// Moment de réception de cette position.
    received_at: f32,
    /// Apparence choisie par le joueur (le corps est dessiné par `editor`).
    look: Appearance,
}

/// Étiquette d'interface qui suit un point de la scène.
#[derive(Component)]
struct Label {
    target: Entity,
    height: f32,
}

#[derive(Component)]
struct HudText;

#[derive(Component)]
struct LogText;

#[derive(Component)]
struct ChatText;

#[derive(Component)]
struct MainCamera;

/// Aide des touches (masquée quand un panneau d'édition est ouvert).
#[derive(Component)]
struct HelpText;

/// Ombre légère sous les textes, pour les lire sur l'herbe comme sur le ciel.
fn shadow() -> TextShadow {
    TextShadow {
        offset: Vec2::splat(1.5),
        color: Color::srgba(0.0, 0.0, 0.0, 0.7),
    }
}

fn world_pos(x: f32, y: f32) -> Vec3 {
    Vec3::new(x, 0.0, y)
}

// ---------------------------------------------------------------------------
// Mise en place de la scène
// ---------------------------------------------------------------------------

fn setup(
    mut commands: Commands,
    mut fonts: ResMut<Assets<Font>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // La police par défaut de Bevy n'a pas les accents : on la remplace par
    // Inter (licence OFL, voir assets/OFL.txt), intégrée au binaire.
    let _ = fonts.insert(
        AssetId::default(),
        Font::from_bytes(include_bytes!("../assets/Inter-Medium.otf").to_vec()),
    );

    let mut mat = |c: Color| {
        materials.add(StandardMaterial {
            base_color: c,
            perceptual_roughness: 0.9,
            ..default()
        })
    };
    let assets = Assets3d {
        free: mat(Color::srgb(0.38, 0.62, 0.30)),
        mine: mat(Color::srgb(0.85, 0.72, 0.35)),
        taken: mat(Color::srgb(0.62, 0.50, 0.70)),
        wall_mat: mat(Color::srgb(0.93, 0.89, 0.80)),
        roof_mat: mat(Color::srgb(0.65, 0.25, 0.20)),
        counter_mat: mat(Color::srgb(0.55, 0.38, 0.22)),
        awning_mat: mat(Color::srgb(0.90, 0.30, 0.35)),
        apple_mat: mat(Color::srgb(0.85, 0.10, 0.10)),
        wall: meshes.add(Cuboid::new(8.0, 4.0, 8.0)),
        roof: meshes.add(Cone::new(6.5, 3.0).mesh().resolution(4)),
        counter: meshes.add(Cuboid::new(3.0, 1.0, 1.2)),
        awning: meshes.add(Cuboid::new(3.4, 0.15, 1.8)),
        apple: meshes.add(Sphere::new(0.15)),
    };

    // Sol sous les parcelles : il apparaît comme des allées entre elles.
    let path = mat(Color::srgb(0.72, 0.66, 0.52));
    let outside = mat(Color::srgb(0.30, 0.50, 0.26));
    commands.spawn((
        Mesh3d(
            meshes.add(
                Plane3d::default()
                    .mesh()
                    .size(WORLD_SIZE + 8.0, WORLD_SIZE + 8.0),
            ),
        ),
        MeshMaterial3d(path),
        Transform::from_xyz(WORLD_SIZE / 2.0, -0.02, WORLD_SIZE / 2.0),
    ));
    commands.spawn((
        Mesh3d(
            meshes.add(
                Plane3d::default()
                    .mesh()
                    .size(WORLD_SIZE * 4.0, WORLD_SIZE * 4.0),
            ),
        ),
        MeshMaterial3d(outside),
        Transform::from_xyz(WORLD_SIZE / 2.0, -0.05, WORLD_SIZE / 2.0),
    ));

    // Une tuile par parcelle, colorée selon son locataire.
    let mut world3d = World3d::default();
    let tile = meshes.add(
        Plane3d::default()
            .mesh()
            .size(PARCEL_SIZE - 3.0, PARCEL_SIZE - 3.0),
    );
    for id in 1..=GRID * GRID {
        let (cx, cy) = cadastre::parcel_center(id);
        let e = commands
            .spawn((
                Mesh3d(tile.clone()),
                MeshMaterial3d(assets.free.clone()),
                Transform::from_translation(world_pos(cx, cy)),
            ))
            .id();
        world3d.tiles.insert(id, e);
    }

    // Une rangée d'arbres autour de la région, pour l'horizon.
    let trunk = meshes.add(Cylinder::new(0.3, 2.0));
    let leaves = meshes.add(Cone::new(2.0, 5.0));
    let trunk_mat = mat(Color::srgb(0.40, 0.28, 0.18));
    let leaves_mat = mat(Color::srgb(0.18, 0.40, 0.20));
    let mut seed: u32 = 12345;
    let mut rand = move || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    for i in 0..160 {
        let t = i as f32 / 160.0 * 4.0;
        let side = t.floor() as i32;
        let f = t.fract() * (WORLD_SIZE + 40.0) - 20.0;
        let off = -12.0 - rand() * 25.0;
        let (x, y) = match side {
            0 => (f, off),
            1 => (WORLD_SIZE - off, f),
            2 => (WORLD_SIZE - f, WORLD_SIZE - off),
            _ => (off, WORLD_SIZE - f),
        };
        let s = 0.8 + rand() * 0.8;
        commands
            .spawn((
                Transform::from_translation(world_pos(x, y)).with_scale(Vec3::splat(s)),
                Visibility::default(),
            ))
            .with_children(|p| {
                p.spawn((
                    Mesh3d(trunk.clone()),
                    MeshMaterial3d(trunk_mat.clone()),
                    Transform::from_xyz(0.0, 1.0, 0.0),
                ));
                p.spawn((
                    Mesh3d(leaves.clone()),
                    MeshMaterial3d(leaves_mat.clone()),
                    Transform::from_xyz(0.0, 4.0, 0.0),
                ));
            });
    }

    // Soleil.
    commands.spawn((
        DirectionalLight {
            illuminance: 9000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(100.0, 200.0, 60.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    commands.spawn((
        Camera3d::default(),
        MainCamera,
        Transform::from_xyz(WORLD_SIZE / 2.0, 20.0, WORLD_SIZE / 2.0 + 20.0)
            .looking_at(world_pos(WORLD_SIZE / 2.0, WORLD_SIZE / 2.0), Vec3::Y),
    ));

    // Interface : informations en haut à gauche, journal en bas à gauche,
    // aide en haut à droite.
    let font = |size: f32| TextFont {
        font_size: FontSize::Px(size),
        ..default()
    };
    commands.spawn((
        Text::new("Connexion au serveur…"),
        font(18.0),
        TextColor(Color::WHITE),
        shadow(),
        HudText,
        Node {
            position_type: PositionType::Absolute,
            top: px(12),
            left: px(12),
            max_width: px(480),
            ..default()
        },
    ));
    commands.spawn((
        Text::new(""),
        font(16.0),
        TextColor(Color::WHITE),
        shadow(),
        LogText,
        Node {
            position_type: PositionType::Absolute,
            bottom: px(44),
            left: px(12),
            max_width: px(640),
            ..default()
        },
    ));
    commands.spawn((
        Text::new(""),
        font(18.0),
        TextColor(Color::srgb(1.0, 0.95, 0.6)),
        shadow(),
        ChatText,
        Node {
            position_type: PositionType::Absolute,
            bottom: px(12),
            left: px(12),
            ..default()
        },
    ));
    commands.spawn((
        Text::new(
            "Z Q S D ou flèches : marcher\n\
             Maj : courir\n\
             A / E ou clic droit glissé : caméra\n\
             Molette : zoom\n\
             Entrée : parler\n\
             C : louer la parcelle (100 pièces)\n\
             M : aller à ma parcelle\n\
             B / T / V : construire, terrain, avatar",
        ),
        font(15.0),
        TextColor(Color::srgba(1.0, 1.0, 1.0, 0.9)),
        shadow(),
        HelpText,
        Node {
            position_type: PositionType::Absolute,
            bottom: px(64),
            right: px(12),
            ..default()
        },
    ));

    commands.insert_resource(world3d);
    commands.insert_resource(assets);
}

// ---------------------------------------------------------------------------
// Réseau → scène
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn receive_net(
    mut commands: Commands,
    net: Res<Net>,
    mut game: ResMut<Game>,
    mut w: ResMut<World3d>,
    assets: Res<Assets3d>,
    time: Res<Time>,
    mut avatars: Query<&mut Avatar>,
    mut inbox: ResMut<editor::Inbox>,
) {
    let events: Vec<NetEvent> = net.rx.lock().unwrap().try_iter().collect();
    let now = time.elapsed_secs();
    for ev in events {
        match ev {
            NetEvent::LoggedIn(acc) => {
                game.log(format!("Bienvenue, {} !", acc.name));
                game.me = Some(acc);
            }
            NetEvent::Account(acc) => game.me = Some(acc),
            NetEvent::Parcels(list) => {
                game.parcels = list.into_iter().map(|p| (p.id, p)).collect();
                refresh_parcels(&mut commands, &game, &mut w, &assets);
            }
            NetEvent::ParcelView(view) => {
                show_view(&mut commands, &mut game, &mut w, &assets, view)
            }
            NetEvent::Info(msg) => game.log(msg),
            NetEvent::Fatal(msg) => {
                game.log(format!("Erreur : {msg}"));
                game.fatal = Some(msg);
            }
            NetEvent::Server(msg) => match msg {
                ServerMsg::Welcome { name, x, y, .. } => {
                    game.log(format!("{name} apparaît en ({x:.0}, {y:.0})"));
                }
                ServerMsg::Error { message } => game.log(format!("Serveur : {message}")),
                ServerMsg::Chat { from, text } => game.log(format!("{from} : {text}")),
                msg @ (ServerMsg::WorldState { .. }
                | ServerMsg::PrimUpdated { .. }
                | ServerMsg::PrimDeleted { .. }
                | ServerMsg::Terrain { .. }) => inbox.0.push(msg),
                ServerMsg::ParcelEntered { view } => {
                    game.current_parcel = view.parcel.id;
                    let who = view
                        .parcel
                        .owner_name
                        .clone()
                        .map(|n| format!("chez {n}"))
                        .unwrap_or_else(|| "libre".into());
                    game.log(format!("Parcelle {} ({who})", view.parcel.id));
                    show_view(&mut commands, &mut game, &mut w, &assets, view);
                }
                ServerMsg::Snapshot {
                    game_time,
                    avatars: states,
                } => {
                    game.game_time = game_time;
                    let my_id = game.my_id();
                    let mut seen = Vec::with_capacity(states.len());
                    for s in states {
                        seen.push(s.account_id);
                        let server = Vec2::new(s.x, s.y);
                        if let Some(&e) = w.avatars.get(&s.account_id) {
                            if let Ok(mut a) = avatars.get_mut(e) {
                                a.server = server;
                                a.received_at = now;
                                if a.look != s.appearance {
                                    a.look = s.appearance;
                                }
                            }
                            continue;
                        }
                        let is_me = Some(s.account_id) == my_id;
                        let (e, label) =
                            spawn_avatar(&mut commands, &s.name, is_me, server, now, s.appearance);
                        w.avatars.insert(s.account_id, e);
                        w.avatar_labels.insert(s.account_id, label);
                        if !is_me {
                            game.log(format!("{} est dans la région", s.name));
                        }
                    }
                    let gone: Vec<i64> = w
                        .avatars
                        .keys()
                        .filter(|id| !seen.contains(id))
                        .copied()
                        .collect();
                    for id in gone {
                        for e in [w.avatars.remove(&id), w.avatar_labels.remove(&id)]
                            .into_iter()
                            .flatten()
                        {
                            commands.entity(e).despawn();
                        }
                    }
                }
            },
        }
    }
}

/// Crée un avatar sans corps : `editor::dress_avatars` l'habille selon son
/// apparence.
fn spawn_avatar(
    commands: &mut Commands,
    name: &str,
    is_me: bool,
    pos: Vec2,
    now: f32,
    look: Appearance,
) -> (Entity, Entity) {
    let avatar = commands
        .spawn((
            Avatar {
                is_me,
                server: pos,
                received_at: now,
                look,
            },
            Transform::from_translation(world_pos(pos.x, pos.y)),
            Visibility::default(),
        ))
        .id();
    let label = commands
        .spawn((
            Text::new(name),
            TextFont {
                font_size: FontSize::Px(16.0),
                ..default()
            },
            TextColor(if is_me {
                Color::srgb(1.0, 0.85, 0.6)
            } else {
                Color::WHITE
            }),
            shadow(),
            TextLayout::default().with_no_wrap(),
            Node {
                position_type: PositionType::Absolute,
                ..default()
            },
            Label {
                target: avatar,
                height: AVATAR_HEIGHT + 0.8,
            },
        ))
        .id();
    (avatar, label)
}

/// Recolore les tuiles et pose une maison sur chaque parcelle louée.
fn refresh_parcels(commands: &mut Commands, game: &Game, w: &mut World3d, assets: &Assets3d) {
    let my_id = game.my_id();
    for (id, p) in &game.parcels {
        let Some(&tile) = w.tiles.get(id) else {
            continue;
        };
        let material = match p.owner_id {
            None => &assets.free,
            Some(o) if Some(o) == my_id => &assets.mine,
            Some(_) => &assets.taken,
        };
        commands
            .entity(tile)
            .insert(MeshMaterial3d(material.clone()));

        if p.owner_id.is_some() && !w.houses.contains_key(id) {
            let (cx, cy) = cadastre::parcel_center(*id);
            let pos = world_pos(cx - 14.0, cy - 14.0);
            let house = commands
                .spawn((Transform::from_translation(pos), Visibility::default()))
                .with_children(|c| {
                    c.spawn((
                        Mesh3d(assets.wall.clone()),
                        MeshMaterial3d(assets.wall_mat.clone()),
                        Transform::from_xyz(0.0, 2.0, 0.0),
                    ));
                    c.spawn((
                        Mesh3d(assets.roof.clone()),
                        MeshMaterial3d(assets.roof_mat.clone()),
                        Transform::from_xyz(0.0, 5.5, 0.0)
                            .with_rotation(Quat::from_rotation_y(PI / 4.0)),
                    ));
                })
                .id();
            let owner = p.owner_name.clone().unwrap_or_default();
            commands.spawn((
                Text::new(format!("Maison de {owner}")),
                TextFont {
                    font_size: FontSize::Px(14.0),
                    ..default()
                },
                TextColor(Color::srgb(1.0, 1.0, 0.85)),
                shadow(),
                TextLayout::default().with_no_wrap(),
                Node {
                    position_type: PositionType::Absolute,
                    ..default()
                },
                Label {
                    target: house,
                    height: 8.0,
                },
            ));
            w.houses.insert(*id, house);
        }
    }
}

/// Affiche ce qu'on sait d'une parcelle visitée (boutique, messages).
fn show_view(
    commands: &mut Commands,
    game: &mut Game,
    w: &mut World3d,
    assets: &Assets3d,
    view: ParcelView,
) {
    let id = view.parcel.id;
    game.parcels.insert(id, view.parcel.clone());
    refresh_parcels(commands, game, w, assets);
    if let Some(shop) = &view.shop {
        if !w.shops.contains_key(&id) {
            let (cx, cy) = cadastre::parcel_center(id);
            let stall = commands
                .spawn((
                    Transform::from_translation(world_pos(cx + 6.0, cy - 4.0)),
                    Visibility::default(),
                ))
                .with_children(|c| {
                    c.spawn((
                        Mesh3d(assets.counter.clone()),
                        MeshMaterial3d(assets.counter_mat.clone()),
                        Transform::from_xyz(0.0, 0.5, 0.0),
                    ));
                    c.spawn((
                        Mesh3d(assets.awning.clone()),
                        MeshMaterial3d(assets.awning_mat.clone()),
                        Transform::from_xyz(0.0, 2.4, 0.2),
                    ));
                    for i in 0..5 {
                        c.spawn((
                            Mesh3d(assets.apple.clone()),
                            MeshMaterial3d(assets.apple_mat.clone()),
                            Transform::from_xyz(-1.0 + i as f32 * 0.5, 1.15, 0.0),
                        ));
                    }
                })
                .id();
            commands.spawn((
                Text::new(format!("Boutique : {}", shop.item)),
                TextFont {
                    font_size: FontSize::Px(14.0),
                    ..default()
                },
                TextColor(Color::srgb(1.0, 0.8, 0.8)),
                shadow(),
                TextLayout::default().with_no_wrap(),
                Node {
                    position_type: PositionType::Absolute,
                    ..default()
                },
                Label {
                    target: stall,
                    height: 3.2,
                },
            ));
            w.shops.insert(id, stall);
        }
    }
    if let Some(s) = &view.settlement {
        if s.units_sold > 0 {
            game.log(format!(
                "Pendant l'absence : {} vente(s), +{} pièces",
                s.units_sold, s.revenue
            ));
        }
    }
    game.view = Some(view);
}

// ---------------------------------------------------------------------------
// Entrées du joueur
// ---------------------------------------------------------------------------

fn keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut typed: MessageReader<KeyboardInput>,
    net: Res<Net>,
    mut game: ResMut<Game>,
    mut rig: ResMut<CameraRig>,
    time: Res<Time>,
) {
    // Saisie du chat.
    for ev in typed.read() {
        if ev.state != ButtonState::Pressed {
            continue;
        }
        match (&mut game.chat, &ev.logical_key) {
            (None, Key::Enter) => {
                game.chat = Some(String::new());
            }
            (Some(text), Key::Enter) => {
                let text = std::mem::take(text);
                if !text.trim().is_empty() {
                    net.send(NetCmd::Region(ClientMsg::Chat { text }));
                }
                game.chat = None;
            }
            (Some(_), Key::Escape) => game.chat = None,
            (Some(text), Key::Backspace) => {
                text.pop();
            }
            (Some(text), _) => {
                if let Some(t) = &ev.text {
                    text.extend(t.chars().filter(|c| !c.is_control()));
                }
            }
            (None, _) => {}
        }
    }

    let dt = time.delta_secs();
    let typing = game.chat.is_some();

    // Caméra : A / E (touches physiques Q / E en QWERTY).
    if !typing {
        if keys.pressed(KeyCode::KeyQ) {
            rig.yaw += 1.8 * dt;
        }
        if keys.pressed(KeyCode::KeyE) {
            rig.yaw -= 1.8 * dt;
        }
    }

    // Déplacement, relatif à la caméra. Les KeyCode sont des positions
    // physiques : KeyW / KeyA sont Z / Q sur un clavier AZERTY.
    let mut input = Vec2::ZERO;
    if !typing {
        if keys.any_pressed([KeyCode::KeyW, KeyCode::ArrowUp]) {
            input.y += 1.0;
        }
        if keys.any_pressed([KeyCode::KeyS, KeyCode::ArrowDown]) {
            input.y -= 1.0;
        }
        if keys.any_pressed([KeyCode::KeyA, KeyCode::ArrowLeft]) {
            input.x -= 1.0;
        }
        if keys.any_pressed([KeyCode::KeyD, KeyCode::ArrowRight]) {
            input.x += 1.0;
        }
    }
    let forward = Vec2::new(-rig.yaw.sin(), -rig.yaw.cos());
    let right = Vec2::new(rig.yaw.cos(), -rig.yaw.sin());
    let speed = if keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
        RUN_SPEED
    } else {
        WALK_SPEED
    };
    let velocity = (forward * input.y + right * input.x).normalize_or_zero() * speed;

    // On n'envoie la vitesse que si elle change (et régulièrement en
    // mouvement, au cas où un paquet se perdrait).
    let now = time.elapsed_secs();
    let changed = velocity.distance(game.velocity) > 0.05;
    let refresh = velocity != Vec2::ZERO && now - game.last_move_sent > 0.5;
    if changed || refresh {
        net.send(NetCmd::Region(ClientMsg::Move {
            vx: velocity.x,
            vy: velocity.y,
        }));
        game.velocity = velocity;
        game.last_move_sent = now;
    }

    if typing {
        return;
    }
    if keys.just_pressed(KeyCode::KeyC) && game.current_parcel > 0 {
        let id = game.current_parcel;
        match game.parcels.get(&id).and_then(|p| p.owner_name.clone()) {
            Some(owner) => game.log(format!("La parcelle {id} est déjà louée par {owner}")),
            None => {
                game.log(format!("Location de la parcelle {id}…"));
                net.send(NetCmd::Claim(id));
            }
        }
    }
    if keys.just_pressed(KeyCode::Semicolon) || keys.just_pressed(KeyCode::KeyM) {
        // Sur AZERTY, la touche M est à la place du point-virgule QWERTY.
        let my_id = game.my_id();
        let mut mine: Vec<i64> = game
            .parcels
            .values()
            .filter(|p| p.owner_id.is_some() && p.owner_id == my_id)
            .map(|p| p.id)
            .collect();
        mine.sort();
        match mine.first() {
            Some(&parcel_id) => net.send(NetCmd::Region(ClientMsg::Teleport { parcel_id })),
            None => game.log(
                "Vous n'avez pas encore de parcelle : appuyez sur C pour louer celle où vous êtes",
            ),
        }
    }
}

fn zoom(mut wheel: MessageReader<MouseWheel>, mut rig: ResMut<CameraRig>) {
    for ev in wheel.read() {
        rig.distance = (rig.distance * (1.0 - ev.y * 0.12)).clamp(MIN_ZOOM, MAX_ZOOM);
    }
}

// ---------------------------------------------------------------------------
// Mouvement, caméra, étiquettes, interface
// ---------------------------------------------------------------------------

fn move_avatars(time: Res<Time>, game: Res<Game>, mut q: Query<(&Avatar, &mut Transform)>) {
    let dt = time.delta_secs();
    let now = time.elapsed_secs();
    for (a, mut t) in &mut q {
        let current = Vec2::new(t.translation.x, t.translation.z);
        let next = if a.is_me {
            // Prédiction locale : on avance tout de suite, puis on corrige
            // vers la position du serveur extrapolée.
            let age = (now - a.received_at).min(0.5) + 0.05;
            let predicted = current + game.velocity * dt;
            let server = a.server + game.velocity * age;
            predicted.lerp(server, 1.0 - (-3.0 * dt).exp())
        } else {
            current.lerp(a.server, 1.0 - (-8.0 * dt).exp())
        };
        let next = next.clamp(Vec2::ZERO, Vec2::splat(WORLD_SIZE));
        let step = next - current;
        if step.length() > 0.01 {
            // La tête regarde vers -Z : on tourne l'avatar dans le sens de la marche.
            let angle = (-step.x).atan2(-step.y);
            let target = Quat::from_rotation_y(angle);
            t.rotation = t.rotation.slerp(target, 1.0 - (-10.0 * dt).exp());
        }
        t.translation = world_pos(next.x, next.y);
    }
}

fn camera_follow(
    game: Res<Game>,
    w: Res<World3d>,
    rig: Res<CameraRig>,
    targets: Query<&Transform, (With<Avatar>, Without<MainCamera>)>,
    mut camera: Query<&mut Transform, With<MainCamera>>,
) {
    let Some(me) = game.my_id().and_then(|id| w.avatars.get(&id)) else {
        return;
    };
    let (Ok(target), Ok(mut cam)) = (targets.get(*me), camera.single_mut()) else {
        return;
    };
    let focus = rig.focus.unwrap_or(target.translation + Vec3::Y * 1.5);
    let pitch = rig.pitch.clamp(0.05, FRAC_PI_2 - 0.05);
    let offset = Vec3::new(
        rig.yaw.sin() * pitch.cos(),
        pitch.sin(),
        rig.yaw.cos() * pitch.cos(),
    ) * rig.distance;
    *cam = Transform::from_translation(focus + offset).looking_at(focus, Vec3::Y);
}

fn place_labels(
    camera: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    targets: Query<&GlobalTransform>,
    mut labels: Query<(&Label, &mut Node, &mut Visibility, &ComputedNode)>,
) {
    let Ok((camera, cam_t)) = camera.single() else {
        return;
    };
    for (label, mut node, mut vis, computed) in &mut labels {
        let Ok(target) = targets.get(label.target) else {
            continue;
        };
        let pos = target.translation() + Vec3::Y * label.height;
        let near = pos.distance(cam_t.translation()) < LABEL_MAX_DIST;
        match camera.world_to_viewport(cam_t, pos) {
            Ok(p) if near => {
                // Centré au-dessus du point (taille en pixels physiques).
                let size = computed.size() * computed.inverse_scale_factor();
                node.left = px(p.x - size.x / 2.0);
                node.top = px(p.y - size.y);
                *vis = Visibility::Inherited;
            }
            _ => *vis = Visibility::Hidden,
        }
    }
}

fn update_hud(
    game: Res<Game>,
    mut hud: Query<&mut Text, (With<HudText>, Without<LogText>, Without<ChatText>)>,
    mut log: Query<&mut Text, (With<LogText>, Without<HudText>, Without<ChatText>)>,
    mut chat: Query<&mut Text, (With<ChatText>, Without<HudText>, Without<LogText>)>,
) {
    if let Ok(mut t) = hud.single_mut() {
        let mut s = String::new();
        if let Some(err) = &game.fatal {
            s.push_str(&format!(
                "Connexion impossible : {err}\n\nLe serveur est-il lancé ?\n(cargo run --bin terrava dans une autre fenêtre)"
            ));
        } else if let Some(me) = &game.me {
            let h = game.game_time % 86_400 / 3600;
            let m = game.game_time % 3600 / 60;
            s.push_str(&format!(
                "{}   {} pièces   Heure de jeu : {h:02}h{m:02}\n",
                me.name, me.coins
            ));
            if let Some(v) = game
                .view
                .as_ref()
                .filter(|v| v.parcel.id == game.current_parcel)
            {
                let p = game.parcels.get(&v.parcel.id).unwrap_or(&v.parcel);
                s.push_str(&format!(
                    "Parcelle {} ({}, {}) : {}\n",
                    p.id,
                    p.gx,
                    p.gy,
                    match &p.owner_name {
                        Some(n) => format!("louée par {n}"),
                        None => "libre, C pour la louer".into(),
                    }
                ));
                if let Some(shop) = &v.shop {
                    s.push_str(&format!(
                        "Boutique : {} à {} pièces, stock {}, {} vendu(s)\n",
                        shop.item, shop.price, shop.stock, shop.total_sold
                    ));
                }
                for msg in v.messages.iter().rev().take(3) {
                    s.push_str(&format!("Mot de {} : « {} »\n", msg.author, msg.text));
                }
            }
        } else {
            s.push_str("Connexion au serveur…");
        }
        if t.0 != s {
            t.0 = s;
        }
    }
    if let Ok(mut t) = log.single_mut() {
        let s = game.log.iter().cloned().collect::<Vec<_>>().join("\n");
        if t.0 != s {
            t.0 = s;
        }
    }
    if let Ok(mut t) = chat.single_mut() {
        let s = match &game.chat {
            Some(text) => format!("Dire : {text}_   (Entrée pour envoyer, Échap pour annuler)"),
            None => String::new(),
        };
        if t.0 != s {
            t.0 = s;
        }
    }
}
