//! Menu d'édition, dans l'esprit de Second Life : construction d'objets
//! (créer, déplacer, pivoter, étirer, colorer), terraformage de sa parcelle,
//! apparence de l'avatar, et contrôle de la caméra (zoom, orbite, centrage).
//!
//! Le serveur fait autorité : le client envoie ses demandes (`ClientMsg`),
//! applique tout de suite le résultat attendu pour que ce soit fluide, puis
//! se recale sur la réponse (`PrimUpdated`, `Terrain`…). Le serveur refuse
//! toute modification hors des parcelles louées par le joueur.

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::RenderAssetUsages,
    input::mouse::AccumulatedMouseMotion,
    mesh::{Indices, PrimitiveTopology},
    picking::hover::Hovered,
    prelude::*,
    ui_widgets::{Activate, Button as UiButton},
    window::PrimaryWindow,
};
use terrava::{
    cadastre::{self, PARCEL_SIZE, WORLD_SIZE},
    protocol::{Appearance, ClientMsg, Prim, PrimShape, ServerMsg, TerraformTool},
    terraform::{self, CELLS, PATCH_RES},
};

use crate::{Avatar, CameraRig, Game, HelpText, MainCamera, Net, NetCmd, World3d, shadow};

/// Intervalle minimal entre deux envois pendant un geste continu (glisser
/// un objet, peindre le terrain).
const SEND_INTERVAL: f32 = 0.1;
/// Taille des tuiles de parcelle (un chemin de 3 m les sépare).
const TILE_SIZE: f32 = PARCEL_SIZE - 3.0;

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Editor::default())
            .insert_resource(Builds::default())
            .insert_resource(Relief::default())
            .insert_resource(Inbox::default())
            .add_systems(Startup, setup_editor)
            .add_observer(on_button)
            .add_systems(
                Update,
                (
                    apply_server,
                    editor_keys,
                    camera_mouse,
                    build_mouse,
                    terrain_mouse,
                    rebuild_terrain,
                    sync_prims,
                    ground_avatars,
                    dress_avatars,
                    update_panels,
                )
                    .chain()
                    .after(crate::move_avatars)
                    .before(crate::camera_follow),
            );
    }
}

// ---------------------------------------------------------------------------
// État
// ---------------------------------------------------------------------------

/// Messages du serveur qui concernent l'éditeur, déposés par `receive_net`.
#[derive(Resource, Default)]
pub struct Inbox(pub Vec<ServerMsg>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PanelKind {
    Build,
    Terrain,
    Avatar,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Gizmo {
    Move,
    Rotate,
    Scale,
}

struct Drag {
    id: i64,
    /// Décalage entre le point saisi et le centre de l'objet.
    offset: Vec3,
    /// Glisser vertical (Maj enfoncée) plutôt qu'horizontal.
    vertical: bool,
    dirty: bool,
}

#[derive(Resource)]
struct Editor {
    panel: Option<PanelKind>,
    gizmo: Gizmo,
    step: f32,
    color: [f32; 3],
    selected: Option<i64>,
    drag: Option<Drag>,
    tool: TerraformTool,
    brush: f32,
    painting: bool,
    last_send: f32,
    /// Point du terrain sous la souris (mode terrain).
    brush_at: Option<Vec3>,
    /// Message affiché dans le panneau (refus, aide…).
    hint: String,
    my_look: Appearance,
    look_loaded: bool,
    /// On attend le retour d'un objet qu'on vient de créer, pour le
    /// sélectionner.
    awaiting_create: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Editor {
            panel: None,
            gizmo: Gizmo::Move,
            step: 0.5,
            color: PALETTE[0],
            selected: None,
            drag: None,
            tool: TerraformTool::Raise,
            brush: 4.0,
            painting: false,
            last_send: 0.0,
            brush_at: None,
            hint: String::new(),
            my_look: Appearance::default(),
            look_loaded: false,
            awaiting_create: false,
        }
    }
}

/// Objets construits dans la région.
#[derive(Resource, Default)]
struct Builds {
    prims: HashMap<i64, Prim>,
    entities: HashMap<i64, Entity>,
    /// Objets à (re)dessiner.
    dirty: HashSet<i64>,
    removed: Vec<i64>,
}

/// Relief des parcelles modifiées.
#[derive(Resource, Default)]
pub struct Relief {
    patches: HashMap<i64, Vec<f32>>,
    dirty: HashSet<i64>,
}

impl Relief {
    /// Hauteur du sol au point (x, y) du monde.
    pub fn height_at(&self, x: f32, y: f32) -> f32 {
        if !(0.0..WORLD_SIZE).contains(&x) || !(0.0..WORLD_SIZE).contains(&y) {
            return 0.0;
        }
        let id = cadastre::parcel_at(x, y);
        match self.patches.get(&id) {
            Some(h) => tile_height(h, id, x, y),
            None => 0.0,
        }
    }
}

/// Hauteur affichée d'une tuile : le relief du patch, ramené à 0 sur le
/// pourtour de la tuile pour rejoindre les chemins sans trou.
fn tile_height(heights: &[f32], parcel_id: i64, x: f32, y: f32) -> f32 {
    let (cx, cy) = cadastre::parcel_center(parcel_id);
    let half = TILE_SIZE / 2.0;
    if (x - cx).abs() >= half || (y - cy).abs() >= half {
        return 0.0;
    }
    terraform::patch_height_at(heights, parcel_id, x, y)
}

#[derive(Resource)]
struct EditorAssets {
    shapes: HashMap<PrimShape, Handle<Mesh>>,
    colors: HashMap<[u8; 3], Handle<StandardMaterial>>,
    highlight: Handle<StandardMaterial>,
    ring: Handle<Mesh>,
    ring_mat: Handle<StandardMaterial>,
    // Morceaux d'avatar.
    torso: Handle<Mesh>,
    limb: Handle<Mesh>,
    head: Handle<Mesh>,
    hair_short: Handle<Mesh>,
    hair_long: Handle<Mesh>,
    hat_brim: Handle<Mesh>,
    hat_top: Handle<Mesh>,
}

#[derive(Component)]
struct PrimEntity;

#[derive(Component)]
struct SelectionBox;

#[derive(Component)]
struct BrushRing;

/// Corps de l'avatar actuellement dessiné, et l'apparence correspondante.
#[derive(Component)]
struct Dressed(Appearance);

#[derive(Component)]
struct Panel(PanelKind);

#[derive(Component)]
struct PanelInfo;

/// Zone d'interface : quand la souris la survole, les clics ne vont pas au
/// monde 3D.
#[derive(Component)]
struct UiZone;

#[derive(Component, Clone, Copy, PartialEq, Debug)]
enum UiAction {
    Open(PanelKind),
    ZoomIn,
    ZoomOut,
    Focus,
    Create(PrimShape),
    Gizmo(Gizmo),
    Nudge(usize, f32),
    Step(f32),
    Color([f32; 3]),
    Duplicate,
    Delete,
    Deselect,
    Tool(TerraformTool),
    Brush(f32),
    Skin([f32; 3]),
    Hair([f32; 3]),
    Shirt([f32; 3]),
    Pants([f32; 3]),
    HairStyle(u8),
    Height(f32),
    Build(f32),
}

const PALETTE: [[f32; 3]; 10] = [
    [0.93, 0.89, 0.80],
    [0.95, 0.95, 0.95],
    [0.25, 0.25, 0.28],
    [0.55, 0.38, 0.22],
    [0.65, 0.25, 0.20],
    [0.90, 0.30, 0.35],
    [0.95, 0.70, 0.20],
    [0.35, 0.65, 0.30],
    [0.25, 0.45, 0.85],
    [0.55, 0.35, 0.75],
];

const SKINS: [[f32; 3]; 6] = [
    [0.98, 0.86, 0.75],
    [0.93, 0.76, 0.62],
    [0.80, 0.60, 0.45],
    [0.62, 0.44, 0.31],
    [0.45, 0.30, 0.20],
    [0.30, 0.20, 0.14],
];

const HAIRS: [[f32; 3]; 7] = [
    [0.08, 0.07, 0.06],
    [0.30, 0.20, 0.12],
    [0.55, 0.35, 0.18],
    [0.90, 0.78, 0.45],
    [0.70, 0.25, 0.12],
    [0.80, 0.80, 0.82],
    [0.35, 0.45, 0.90],
];

const CLOTHES: [[f32; 3]; 8] = [
    [0.95, 0.45, 0.20],
    [0.85, 0.20, 0.25],
    [0.25, 0.45, 0.85],
    [0.20, 0.25, 0.40],
    [0.30, 0.60, 0.35],
    [0.95, 0.95, 0.95],
    [0.15, 0.15, 0.17],
    [0.60, 0.45, 0.30],
];

fn color(c: [f32; 3]) -> Color {
    Color::srgb(c[0], c[1], c[2])
}

fn color_key(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn world_xy(v: Vec3) -> (f32, f32) {
    (v.x, v.z)
}

// ---------------------------------------------------------------------------
// Construction de l'interface
// ---------------------------------------------------------------------------

const BTN: Color = Color::srgba(0.12, 0.14, 0.18, 0.88);
const BTN_HOVER: Color = Color::srgba(0.22, 0.26, 0.34, 0.95);
const BTN_ACTIVE: Color = Color::srgba(0.85, 0.55, 0.15, 0.95);
const PANEL_BG: Color = Color::srgba(0.05, 0.06, 0.09, 0.78);

fn font(size: f32) -> TextFont {
    TextFont {
        font_size: FontSize::Px(size),
        ..default()
    }
}

fn spawn_button(p: &mut ChildSpawnerCommands, label: &str, action: UiAction) {
    p.spawn((
        UiButton,
        Hovered::default(),
        action,
        Node {
            padding: UiRect::axes(px(9), px(5)),
            border: UiRect::all(px(1)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(5)),
            ..default()
        },
        BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.25)),
        BackgroundColor(BTN),
    ))
    .with_children(|b| {
        b.spawn((Text::new(label), font(14.0), TextColor(Color::WHITE)));
    });
}

/// Pastille de couleur cliquable.
fn spawn_swatch(p: &mut ChildSpawnerCommands, c: [f32; 3], action: UiAction) {
    p.spawn((
        UiButton,
        Hovered::default(),
        action,
        Node {
            width: px(22),
            height: px(22),
            border: UiRect::all(px(2)),
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BorderColor::all(Color::srgba(0.0, 0.0, 0.0, 0.5)),
        BackgroundColor(color(c)),
    ));
}

fn row(p: &mut ChildSpawnerCommands, title: &str, f: impl FnOnce(&mut ChildSpawnerCommands)) {
    p.spawn(Node {
        flex_direction: FlexDirection::Row,
        flex_wrap: FlexWrap::Wrap,
        align_items: AlignItems::Center,
        column_gap: px(4),
        row_gap: px(4),
        ..default()
    })
    .with_children(|r| {
        if !title.is_empty() {
            r.spawn((
                Text::new(title),
                font(14.0),
                TextColor(Color::srgb(0.85, 0.85, 0.85)),
                Node {
                    width: px(78),
                    ..default()
                },
            ));
        }
        f(r);
    });
}

fn panel_title(p: &mut ChildSpawnerCommands, title: &str) {
    p.spawn((
        Text::new(title),
        font(17.0),
        TextColor(Color::srgb(1.0, 0.85, 0.5)),
        shadow(),
    ));
}

fn setup_editor(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut shapes = HashMap::new();
    shapes.insert(PrimShape::Cube, meshes.add(Cuboid::new(1.0, 1.0, 1.0)));
    shapes.insert(PrimShape::Sphere, meshes.add(Sphere::new(0.5)));
    shapes.insert(PrimShape::Cylinder, meshes.add(Cylinder::new(0.5, 1.0)));
    shapes.insert(PrimShape::Cone, meshes.add(Cone::new(0.5, 1.0)));
    shapes.insert(PrimShape::Torus, meshes.add(Torus::new(0.3, 0.5)));
    let unlit = |materials: &mut Assets<StandardMaterial>, c: Color| {
        materials.add(StandardMaterial {
            base_color: c,
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        })
    };
    let assets = EditorAssets {
        shapes,
        colors: HashMap::new(),
        highlight: unlit(&mut materials, Color::srgba(1.0, 0.85, 0.2, 0.35)),
        ring: meshes.add(Torus::new(0.94, 1.0)),
        ring_mat: unlit(&mut materials, Color::srgba(1.0, 0.95, 0.3, 0.9)),
        torso: meshes.add(Capsule3d::new(0.22, 0.45)),
        limb: meshes.add(Capsule3d::new(0.08, 0.6)),
        head: meshes.add(Sphere::new(0.15)),
        hair_short: meshes.add(Sphere::new(0.165)),
        hair_long: meshes.add(Capsule3d::new(0.165, 0.25)),
        hat_brim: meshes.add(Cylinder::new(0.3, 0.03)),
        hat_top: meshes.add(Cylinder::new(0.16, 0.22)),
    };

    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.08, 1.08, 1.08))),
        MeshMaterial3d(assets.highlight.clone()),
        Transform::default(),
        Visibility::Hidden,
        SelectionBox,
    ));
    commands.spawn((
        Mesh3d(assets.ring.clone()),
        MeshMaterial3d(assets.ring_mat.clone()),
        Transform::default(),
        Visibility::Hidden,
        BrushRing,
    ));
    commands.insert_resource(assets);

    // Barre d'outils, en bas au centre.
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            bottom: px(10),
            width: percent(100),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|outer| {
            outer
                .spawn((
                    UiZone,
                    Hovered::default(),
                    Node {
                        flex_direction: FlexDirection::Row,
                        column_gap: px(6),
                        padding: UiRect::all(px(6)),
                        border_radius: BorderRadius::all(px(8)),
                        ..default()
                    },
                    BackgroundColor(PANEL_BG),
                ))
                .with_children(|bar| {
                    spawn_button(bar, "Construire (B)", UiAction::Open(PanelKind::Build));
                    spawn_button(bar, "Terrain (T)", UiAction::Open(PanelKind::Terrain));
                    spawn_button(bar, "Avatar (V)", UiAction::Open(PanelKind::Avatar));
                    spawn_button(bar, "Zoom +", UiAction::ZoomIn);
                    spawn_button(bar, "Zoom −", UiAction::ZoomOut);
                    spawn_button(bar, "Centrer (F)", UiAction::Focus);
                });
        });

    // Panneaux, à droite.
    let panel = |kind| {
        (
            Panel(kind),
            UiZone,
            Hovered::default(),
            Node {
                display: Display::None,
                position_type: PositionType::Absolute,
                right: px(12),
                top: px(12),
                width: px(330),
                flex_direction: FlexDirection::Column,
                row_gap: px(7),
                padding: UiRect::all(px(10)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(PANEL_BG),
        )
    };
    let info = || {
        (
            Text::new(""),
            font(13.0),
            TextColor(Color::srgb(0.9, 0.95, 1.0)),
            PanelInfo,
        )
    };

    commands.spawn(panel(PanelKind::Build)).with_children(|p| {
        panel_title(p, "Construction");
        row(p, "Créer", |r| {
            for s in PrimShape::ALL {
                spawn_button(r, s.label(), UiAction::Create(s));
            }
        });
        row(p, "Outil", |r| {
            spawn_button(r, "Déplacer", UiAction::Gizmo(Gizmo::Move));
            spawn_button(r, "Pivoter", UiAction::Gizmo(Gizmo::Rotate));
            spawn_button(r, "Étirer", UiAction::Gizmo(Gizmo::Scale));
        });
        for (axis, name) in [(0, "X (est)"), (1, "Y (haut)"), (2, "Z (sud)")] {
            row(p, name, |r| {
                spawn_button(r, "  −  ", UiAction::Nudge(axis, -1.0));
                spawn_button(r, "  +  ", UiAction::Nudge(axis, 1.0));
            });
        }
        row(p, "Pas", |r| {
            spawn_button(r, "0,1", UiAction::Step(0.1));
            spawn_button(r, "0,5", UiAction::Step(0.5));
            spawn_button(r, "1", UiAction::Step(1.0));
            spawn_button(r, "5", UiAction::Step(5.0));
        });
        row(p, "Couleur", |r| {
            for c in PALETTE {
                spawn_swatch(r, c, UiAction::Color(c));
            }
        });
        row(p, "", |r| {
            spawn_button(r, "Dupliquer", UiAction::Duplicate);
            spawn_button(r, "Supprimer", UiAction::Delete);
            spawn_button(r, "Désélect.", UiAction::Deselect);
        });
        p.spawn(info());
    });

    commands
        .spawn(panel(PanelKind::Terrain))
        .with_children(|p| {
            panel_title(p, "Terraformage");
            row(p, "Outil", |r| {
                spawn_button(r, "Élever", UiAction::Tool(TerraformTool::Raise));
                spawn_button(r, "Abaisser", UiAction::Tool(TerraformTool::Lower));
                spawn_button(r, "Lisser", UiAction::Tool(TerraformTool::Smooth));
                spawn_button(r, "Aplanir", UiAction::Tool(TerraformTool::Flatten));
            });
            row(p, "Pinceau", |r| {
                spawn_button(r, "Petit", UiAction::Brush(2.0));
                spawn_button(r, "Moyen", UiAction::Brush(4.0));
                spawn_button(r, "Grand", UiAction::Brush(8.0));
                spawn_button(r, "Énorme", UiAction::Brush(14.0));
            });
            p.spawn(info());
        });

    commands.spawn(panel(PanelKind::Avatar)).with_children(|p| {
        panel_title(p, "Mon avatar");
        row(p, "Peau", |r| {
            for c in SKINS {
                spawn_swatch(r, c, UiAction::Skin(c));
            }
        });
        row(p, "Cheveux", |r| {
            for c in HAIRS {
                spawn_swatch(r, c, UiAction::Hair(c));
            }
        });
        row(p, "Coiffure", |r| {
            spawn_button(r, "Aucune", UiAction::HairStyle(0));
            spawn_button(r, "Courte", UiAction::HairStyle(1));
            spawn_button(r, "Longue", UiAction::HairStyle(2));
            spawn_button(r, "Chapeau", UiAction::HairStyle(3));
        });
        row(p, "Haut", |r| {
            for c in CLOTHES {
                spawn_swatch(r, c, UiAction::Shirt(c));
            }
        });
        row(p, "Bas", |r| {
            for c in CLOTHES {
                spawn_swatch(r, c, UiAction::Pants(c));
            }
        });
        row(p, "Taille", |r| {
            spawn_button(r, "  −  ", UiAction::Height(-0.05));
            spawn_button(r, "  +  ", UiAction::Height(0.05));
        });
        row(p, "Carrure", |r| {
            spawn_button(r, "  −  ", UiAction::Build(-0.1));
            spawn_button(r, "  +  ", UiAction::Build(0.1));
        });
        p.spawn(info());
    });
}

// ---------------------------------------------------------------------------
// Réseau
// ---------------------------------------------------------------------------

fn apply_server(
    mut inbox: ResMut<Inbox>,
    mut builds: ResMut<Builds>,
    mut relief: ResMut<Relief>,
    mut editor: ResMut<Editor>,
    game: Res<Game>,
) {
    for msg in inbox.0.drain(..) {
        match msg {
            ServerMsg::WorldState {
                prims,
                terrain,
                appearance,
            } => {
                let old: Vec<i64> = builds.prims.keys().copied().collect();
                builds.removed.extend(old);
                builds.prims.clear();
                for p in prims {
                    builds.dirty.insert(p.id);
                    builds.prims.insert(p.id, p);
                }
                for patch in terrain {
                    relief.dirty.insert(patch.parcel_id);
                    relief.patches.insert(patch.parcel_id, patch.heights);
                }
                editor.my_look = appearance;
                editor.look_loaded = true;
            }
            ServerMsg::PrimUpdated { prim } => {
                // Pendant qu'on glisse un objet, on garde notre version locale.
                if editor.drag.as_ref().is_some_and(|d| d.id == prim.id) {
                    continue;
                }
                let is_new = !builds.prims.contains_key(&prim.id);
                let mine = Some(prim.owner_id) == game.my_id();
                builds.dirty.insert(prim.id);
                let id = prim.id;
                builds.prims.insert(id, prim);
                // Un objet qu'on vient de créer est sélectionné d'office.
                if is_new
                    && mine
                    && editor.panel == Some(PanelKind::Build)
                    && editor.awaiting_create
                {
                    editor.selected = Some(id);
                    editor.awaiting_create = false;
                }
            }
            ServerMsg::PrimDeleted { id } => {
                builds.prims.remove(&id);
                builds.removed.push(id);
                if editor.selected == Some(id) {
                    editor.selected = None;
                }
            }
            ServerMsg::Terrain { patch } => {
                relief.dirty.insert(patch.parcel_id);
                relief.patches.insert(patch.parcel_id, patch.heights);
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Boutons
// ---------------------------------------------------------------------------

/// Le joueur loue-t-il la parcelle `id` ?
fn is_mine(game: &Game, parcel_id: i64) -> bool {
    let me = game.my_id();
    me.is_some() && game.parcels.get(&parcel_id).and_then(|p| p.owner_id) == me
}

fn can_edit(game: &Game, prim: &Prim) -> bool {
    is_mine(game, prim.parcel_id)
}

/// Applique `f` à l'objet sélectionné, s'il est à nous, et l'envoie au serveur.
fn edit_selected(
    editor: &mut Editor,
    builds: &mut Builds,
    game: &Game,
    net: &Net,
    f: impl FnOnce(&mut Prim),
) {
    let Some(id) = editor.selected else {
        editor.hint = "Choisissez d'abord un objet (clic gauche dessus).".into();
        return;
    };
    let Some(prim) = builds.prims.get_mut(&id) else {
        return;
    };
    if !can_edit(game, prim) {
        editor.hint = "Cet objet n'est pas sur votre parcelle.".into();
        return;
    }
    let before = prim.clone();
    f(prim);
    prim.sanitize();
    let (x, y) = (prim.pos[0], prim.pos[2]);
    if !is_mine(game, cadastre::parcel_at(x, y))
        || !(0.0..WORLD_SIZE).contains(&x)
        || !(0.0..WORLD_SIZE).contains(&y)
    {
        *prim = before;
        editor.hint = "Impossible : l'objet sortirait de votre parcelle.".into();
        return;
    }
    editor.hint.clear();
    builds.dirty.insert(id);
    net.send(NetCmd::Region(ClientMsg::UpdatePrim { prim: prim.clone() }));
}

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

#[allow(clippy::too_many_arguments)]
fn on_button(
    ev: On<Activate>,
    actions: Query<&UiAction>,
    mut editor: ResMut<Editor>,
    mut builds: ResMut<Builds>,
    mut rig: ResMut<CameraRig>,
    net: Res<Net>,
    game: Res<Game>,
    w: Res<World3d>,
    avatars: Query<&Transform, With<Avatar>>,
    relief: Res<Relief>,
) {
    let Ok(&action) = actions.get(ev.entity) else {
        return;
    };
    let editor = &mut *editor;
    match action {
        UiAction::Open(kind) => toggle_panel(editor, kind),
        UiAction::ZoomIn => {
            rig.distance = (rig.distance / 1.3).clamp(crate::MIN_ZOOM, crate::MAX_ZOOM)
        }
        UiAction::ZoomOut => {
            rig.distance = (rig.distance * 1.3).clamp(crate::MIN_ZOOM, crate::MAX_ZOOM)
        }
        UiAction::Focus => focus(editor, &builds, &mut rig),
        UiAction::Create(shape) => {
            let Some(me) = game
                .my_id()
                .and_then(|id| w.avatars.get(&id))
                .and_then(|e| avatars.get(*e).ok())
            else {
                return;
            };
            // Devant l'avatar, dans la direction de la caméra.
            let forward = Vec2::new(-rig.yaw.sin(), -rig.yaw.cos());
            let at = Vec2::new(me.translation.x, me.translation.z) + forward * 3.0;
            if !is_mine(&game, cadastre::parcel_at(at.x, at.y)) {
                editor.hint = "Placez-vous sur votre parcelle pour construire (C pour louer, M pour y aller).".into();
                return;
            }
            let ground = relief.height_at(at.x, at.y);
            editor.hint.clear();
            editor.awaiting_create = true;
            net.send(NetCmd::Region(ClientMsg::CreatePrim {
                shape,
                pos: [at.x, ground + 0.5, at.y],
                rot: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
                color: editor.color,
            }));
        }
        UiAction::Gizmo(g) => editor.gizmo = g,
        UiAction::Step(s) => editor.step = s,
        UiAction::Nudge(axis, sign) => {
            let (gizmo, step) = (editor.gizmo, editor.step);
            edit_selected(editor, &mut builds, &game, &net, |p| match gizmo {
                Gizmo::Move => p.pos[axis] += sign * step,
                Gizmo::Scale => p.scale[axis] += sign * step,
                Gizmo::Rotate => {
                    // Le pas sert aussi d'angle : 0,1 → 5°, 0,5 → 15°, 1 → 45°, 5 → 90°.
                    let deg = match step {
                        s if s <= 0.1 => 5.0,
                        s if s <= 0.5 => 15.0,
                        s if s <= 1.0 => 45.0,
                        _ => 90.0,
                    };
                    let q = Quat::from_axis_angle(AXES[axis], (sign * deg as f32).to_radians())
                        * Quat::from_array(p.rot);
                    p.rot = q.normalize().to_array();
                }
            });
        }
        UiAction::Color(c) => {
            editor.color = c;
            if editor.selected.is_some() {
                edit_selected(editor, &mut builds, &game, &net, |p| p.color = c);
            }
        }
        UiAction::Duplicate => {
            let Some(p) = editor.selected.and_then(|id| builds.prims.get(&id)) else {
                editor.hint = "Choisissez d'abord un objet à dupliquer.".into();
                return;
            };
            let mut pos = p.pos;
            pos[0] += p.scale[0].max(0.5);
            if !is_mine(&game, cadastre::parcel_at(pos[0], pos[2])) {
                pos[0] -= 2.0 * p.scale[0].max(0.5);
            }
            editor.awaiting_create = true;
            net.send(NetCmd::Region(ClientMsg::CreatePrim {
                shape: p.shape,
                pos,
                rot: p.rot,
                scale: p.scale,
                color: p.color,
            }));
        }
        UiAction::Delete => delete_selected(editor, &builds, &game, &net),
        UiAction::Deselect => editor.selected = None,
        UiAction::Tool(t) => editor.tool = t,
        UiAction::Brush(b) => editor.brush = b,
        UiAction::Skin(c) => change_look(editor, &net, |a| a.skin = c),
        UiAction::Hair(c) => change_look(editor, &net, |a| a.hair = c),
        UiAction::Shirt(c) => change_look(editor, &net, |a| a.shirt = c),
        UiAction::Pants(c) => change_look(editor, &net, |a| a.pants = c),
        UiAction::HairStyle(s) => change_look(editor, &net, |a| a.hair_style = s),
        UiAction::Height(d) => change_look(editor, &net, |a| a.height += d),
        UiAction::Build(d) => change_look(editor, &net, |a| a.build += d),
    }
}

fn toggle_panel(editor: &mut Editor, kind: PanelKind) {
    editor.panel = if editor.panel == Some(kind) {
        None
    } else {
        Some(kind)
    };
    editor.drag = None;
    editor.painting = false;
    editor.hint.clear();
}

fn focus(editor: &mut Editor, builds: &Builds, rig: &mut CameraRig) {
    match editor.selected.and_then(|id| builds.prims.get(&id)) {
        Some(p) if rig.focus.is_none() => {
            rig.focus = Some(Vec3::from_array(p.pos));
            rig.distance =
                (p.scale.iter().fold(0.0f32, |a, b| a.max(*b)) * 3.0).clamp(crate::MIN_ZOOM, 30.0);
        }
        _ => rig.focus = None,
    }
}

fn delete_selected(editor: &mut Editor, builds: &Builds, game: &Game, net: &Net) {
    let Some(p) = editor.selected.and_then(|id| builds.prims.get(&id)) else {
        return;
    };
    if !can_edit(game, p) {
        editor.hint = "Cet objet n'est pas sur votre parcelle.".into();
        return;
    }
    net.send(NetCmd::Region(ClientMsg::DeletePrim { id: p.id }));
    editor.selected = None;
}

fn change_look(editor: &mut Editor, net: &Net, f: impl FnOnce(&mut Appearance)) {
    f(&mut editor.my_look);
    editor.my_look.sanitize();
    net.send(NetCmd::Region(ClientMsg::SetAppearance {
        appearance: editor.my_look.clone(),
    }));
}

// ---------------------------------------------------------------------------
// Clavier et souris
// ---------------------------------------------------------------------------

fn editor_keys(
    keys: Res<ButtonInput<KeyCode>>,
    game: Res<Game>,
    mut editor: ResMut<Editor>,
    builds: Res<Builds>,
    mut rig: ResMut<CameraRig>,
    net: Res<Net>,
) {
    if game.chat.is_some() {
        return;
    }
    // Marcher ramène la caméra sur l'avatar.
    if game.velocity != Vec2::ZERO {
        rig.focus = None;
    }
    let editor = &mut *editor;
    if keys.just_pressed(KeyCode::KeyB) {
        toggle_panel(editor, PanelKind::Build);
    }
    if keys.just_pressed(KeyCode::KeyT) {
        toggle_panel(editor, PanelKind::Terrain);
    }
    if keys.just_pressed(KeyCode::KeyV) {
        toggle_panel(editor, PanelKind::Avatar);
    }
    if keys.just_pressed(KeyCode::KeyF) {
        focus(editor, &builds, &mut rig);
    }
    if keys.just_pressed(KeyCode::Delete) {
        delete_selected(editor, &builds, &game, &net);
    }
    if keys.just_pressed(KeyCode::Escape) {
        if editor.selected.is_some() {
            editor.selected = None;
        } else {
            editor.panel = None;
        }
        rig.focus = None;
    }
}

fn pointer_over_ui(zones: &Query<&Hovered, With<UiZone>>) -> bool {
    zones.iter().any(|h| h.0)
}

fn cursor_ray(
    windows: &Query<&Window, With<PrimaryWindow>>,
    camera: &Query<(&Camera, &GlobalTransform), With<MainCamera>>,
) -> Option<Ray3d> {
    let cursor = windows.single().ok()?.cursor_position()?;
    let (camera, cam_t) = camera.single().ok()?;
    camera.viewport_to_world(cam_t, cursor).ok()
}

/// Clic droit glissé : tourner la caméra autour de l'avatar (ou de l'objet
/// centré avec F).
fn camera_mouse(
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    mut rig: ResMut<CameraRig>,
) {
    if buttons.pressed(MouseButton::Right) {
        rig.yaw -= motion.delta.x * 0.006;
        rig.pitch = (rig.pitch + motion.delta.y * 0.006).clamp(0.05, 1.5);
    }
}

/// Intersection rayon / objet (boîte orientée englobante). Retourne la
/// distance le long du rayon.
fn ray_prim(ray: &Ray3d, p: &Prim) -> Option<f32> {
    let inv = Quat::from_array(p.rot).inverse();
    let scale = Vec3::from_array(p.scale);
    let o = inv * (ray.origin - Vec3::from_array(p.pos)) / scale;
    let d = inv * *ray.direction / scale;
    let (mut tmin, mut tmax) = (0.0f32, f32::MAX);
    for i in 0..3 {
        if d[i].abs() < 1e-8 {
            if o[i].abs() > 0.5 {
                return None;
            }
            continue;
        }
        let t1 = (-0.5 - o[i]) / d[i];
        let t2 = (0.5 - o[i]) / d[i];
        tmin = tmin.max(t1.min(t2));
        tmax = tmax.min(t1.max(t2));
        if tmin > tmax {
            return None;
        }
    }
    Some(tmin)
}

fn ray_plane_y(ray: &Ray3d, y: f32) -> Option<Vec3> {
    let d = *ray.direction;
    if d.y.abs() < 1e-4 {
        return None;
    }
    let t = (y - ray.origin.y) / d.y;
    (t > 0.0).then(|| ray.origin + d * t)
}

/// Point du terrain visé par le rayon (marche le long du rayon puis
/// dichotomie).
fn ray_terrain(ray: &Ray3d, relief: &Relief) -> Option<Vec3> {
    let d = *ray.direction;
    let below = |p: Vec3| p.y <= relief.height_at(p.x, p.z);
    let mut prev = ray.origin;
    if below(prev) {
        return None;
    }
    let mut t = 0.0;
    while t < 600.0 {
        t += 0.5;
        let p = ray.origin + d * t;
        if p.y < terraform::MIN_HEIGHT - 1.0 {
            return None;
        }
        if below(p) {
            let (mut a, mut b) = (prev, p);
            for _ in 0..10 {
                let m = (a + b) / 2.0;
                if below(m) {
                    b = m;
                } else {
                    a = m;
                }
            }
            return Some(b);
        }
        prev = p;
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_mouse(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    zones: Query<&Hovered, With<UiZone>>,
    mut editor: ResMut<Editor>,
    mut builds: ResMut<Builds>,
    game: Res<Game>,
    net: Res<Net>,
    time: Res<Time>,
) {
    if editor.panel != Some(PanelKind::Build) {
        return;
    }
    let editor = &mut *editor;
    let Some(ray) = cursor_ray(&windows, &camera) else {
        return;
    };

    if buttons.just_pressed(MouseButton::Left) && !pointer_over_ui(&zones) {
        let hit = builds
            .prims
            .values()
            .filter_map(|p| ray_prim(&ray, p).map(|t| (t, p)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match hit {
            Some((t, p)) => {
                editor.selected = Some(p.id);
                editor.hint.clear();
                if editor.gizmo == Gizmo::Move && can_edit(&game, p) {
                    let grab = ray.origin + *ray.direction * t;
                    let vertical = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
                    let anchor = if vertical {
                        grab
                    } else {
                        ray_plane_y(&ray, p.pos[1]).unwrap_or(grab)
                    };
                    editor.drag = Some(Drag {
                        id: p.id,
                        offset: Vec3::from_array(p.pos) - anchor,
                        vertical,
                        dirty: false,
                    });
                }
            }
            None => editor.selected = None,
        }
    }

    let Some(drag) = editor.drag.as_mut() else {
        return;
    };
    let builds = &mut *builds;
    let Some(prim) = builds.prims.get_mut(&drag.id) else {
        editor.drag = None;
        return;
    };
    if buttons.pressed(MouseButton::Left) {
        let pos = Vec3::from_array(prim.pos);
        let target = if drag.vertical {
            // Plan vertical face à la caméra, passant par l'objet.
            let n = Vec3::new(ray.direction.x, 0.0, ray.direction.z).normalize_or_zero();
            let denom = n.dot(*ray.direction);
            if denom.abs() < 1e-4 {
                None
            } else {
                let t = n.dot(pos - drag.offset - ray.origin) / denom;
                (t > 0.0).then(|| {
                    let p = ray.origin + *ray.direction * t + drag.offset;
                    Vec3::new(pos.x, p.y, pos.z)
                })
            }
        } else {
            ray_plane_y(&ray, pos.y - drag.offset.y).map(|p| {
                let p = p + drag.offset;
                Vec3::new(p.x, pos.y, p.z)
            })
        };
        if let Some(t) = target {
            let inside = (0.0..WORLD_SIZE).contains(&t.x) && (0.0..WORLD_SIZE).contains(&t.z);
            if inside && is_mine(&game, cadastre::parcel_at(t.x, t.z)) && t.distance(pos) > 1e-3 {
                prim.pos = t.to_array();
                prim.sanitize();
                drag.dirty = true;
                builds.dirty.insert(drag.id);
            }
        }
    }
    let released = !buttons.pressed(MouseButton::Left);
    let now = time.elapsed_secs();
    if drag.dirty && (released || now - editor.last_send > SEND_INTERVAL) {
        net.send(NetCmd::Region(ClientMsg::UpdatePrim { prim: prim.clone() }));
        drag.dirty = false;
        editor.last_send = now;
    }
    if released {
        editor.drag = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn terrain_mouse(
    buttons: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    zones: Query<&Hovered, With<UiZone>>,
    mut editor: ResMut<Editor>,
    mut relief: ResMut<Relief>,
    game: Res<Game>,
    net: Res<Net>,
    time: Res<Time>,
    mut ring: Query<(&mut Transform, &mut Visibility), With<BrushRing>>,
) {
    let Ok((mut ring_t, mut ring_v)) = ring.single_mut() else {
        return;
    };
    let editor = &mut *editor;
    let hit = (editor.panel == Some(PanelKind::Terrain))
        .then(|| cursor_ray(&windows, &camera))
        .flatten()
        .and_then(|ray| ray_terrain(&ray, &relief))
        .filter(|p| (0.0..WORLD_SIZE).contains(&p.x) && (0.0..WORLD_SIZE).contains(&p.z));
    editor.brush_at = hit;
    let Some(at) = hit.filter(|_| !pointer_over_ui(&zones)) else {
        *ring_v = Visibility::Hidden;
        editor.painting = false;
        return;
    };
    *ring_v = Visibility::Visible;
    ring_t.translation = at + Vec3::Y * 0.25;
    ring_t.scale = Vec3::new(editor.brush, 1.0, editor.brush);

    if buttons.just_pressed(MouseButton::Left) {
        editor.painting = true;
    }
    if !buttons.pressed(MouseButton::Left) {
        editor.painting = false;
    }
    let now = time.elapsed_secs();
    if !editor.painting || now - editor.last_send < SEND_INTERVAL {
        return;
    }
    let (x, y) = world_xy(at);
    let parcel_id = cadastre::parcel_at(x, y);
    if !is_mine(&game, parcel_id) {
        editor.hint = format!(
            "La parcelle {parcel_id} n'est pas à vous : vous ne pouvez modeler que la vôtre."
        );
        return;
    }
    editor.hint.clear();
    editor.last_send = now;
    net.send(NetCmd::Region(ClientMsg::Terraform {
        tool: editor.tool,
        x,
        y,
        radius: editor.brush,
    }));
    // Prédiction locale : même calcul que le serveur, qui renverra le
    // résultat officiel.
    let patch = relief
        .patches
        .entry(parcel_id)
        .or_insert_with(|| terraform::base_patch(parcel_id));
    if terraform::apply_brush(patch, parcel_id, editor.tool, x, y, editor.brush) {
        relief.dirty.insert(parcel_id);
    }
}

// ---------------------------------------------------------------------------
// Scène : terrain, objets, avatars
// ---------------------------------------------------------------------------

/// Résolution du maillage d'une tuile (points par côté).
const TILE_RES: usize = 2 * CELLS + 1;

fn tile_mesh(relief: &Relief, parcel_id: i64) -> Mesh {
    let (cx, cy) = cadastre::parcel_center(parcel_id);
    let half = TILE_SIZE / 2.0;
    let step = TILE_SIZE / (TILE_RES - 1) as f32;
    let h = |x: f32, y: f32| relief.height_at(x, y);
    let mut positions = Vec::with_capacity(TILE_RES * TILE_RES);
    let mut normals = Vec::with_capacity(TILE_RES * TILE_RES);
    let mut uvs = Vec::with_capacity(TILE_RES * TILE_RES);
    for j in 0..TILE_RES {
        for i in 0..TILE_RES {
            let (u, v) = (-half + i as f32 * step, -half + j as f32 * step);
            let (x, y) = (cx + u, cy + v);
            // Le pourtour reste à 0 pour rejoindre les chemins.
            let edge = i == 0 || j == 0 || i == TILE_RES - 1 || j == TILE_RES - 1;
            let height = if edge { 0.0 } else { h(x, y) };
            positions.push([u, height, v]);
            let e = 0.5;
            let n = Vec3::new(
                h(x - e, y) - h(x + e, y),
                2.0 * e,
                h(x, y - e) - h(x, y + e),
            )
            .normalize();
            normals.push(n.to_array());
            uvs.push([
                i as f32 / (TILE_RES - 1) as f32,
                j as f32 / (TILE_RES - 1) as f32,
            ]);
        }
    }
    let mut indices = Vec::with_capacity((TILE_RES - 1) * (TILE_RES - 1) * 6);
    for j in 0..TILE_RES - 1 {
        for i in 0..TILE_RES - 1 {
            let a = (j * TILE_RES + i) as u32;
            let b = a + TILE_RES as u32;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(Indices::U32(indices))
}

fn rebuild_terrain(
    mut commands: Commands,
    mut relief: ResMut<Relief>,
    w: Res<World3d>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    if relief.dirty.is_empty() {
        return;
    }
    let dirty: Vec<i64> = relief.dirty.drain().collect();
    for id in dirty {
        if let Some(&tile) = w.tiles.get(&id) {
            let mesh = meshes.add(tile_mesh(&relief, id));
            commands.entity(tile).insert(Mesh3d(mesh));
        }
    }
    debug_assert_eq!(PATCH_RES, CELLS + 1);
}

fn material_for(
    assets: &mut EditorAssets,
    materials: &mut Assets<StandardMaterial>,
    c: [f32; 3],
) -> Handle<StandardMaterial> {
    assets
        .colors
        .entry(color_key(c))
        .or_insert_with(|| {
            materials.add(StandardMaterial {
                base_color: color(c),
                perceptual_roughness: 0.8,
                ..default()
            })
        })
        .clone()
}

fn prim_transform(p: &Prim) -> Transform {
    Transform {
        translation: Vec3::from_array(p.pos),
        rotation: Quat::from_array(p.rot),
        scale: Vec3::from_array(p.scale),
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_prims(
    mut commands: Commands,
    mut builds: ResMut<Builds>,
    mut assets: ResMut<EditorAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    editor: Res<Editor>,
    mut prims: Query<
        (
            &mut Transform,
            &mut Mesh3d,
            &mut MeshMaterial3d<StandardMaterial>,
        ),
        With<PrimEntity>,
    >,
    mut selection: Query<
        (&mut Transform, &mut Visibility),
        (With<SelectionBox>, Without<PrimEntity>),
    >,
) {
    let builds = &mut *builds;
    for id in builds.removed.drain(..) {
        if let Some(e) = builds.entities.remove(&id) {
            commands.entity(e).despawn();
        }
    }
    for id in builds.dirty.drain() {
        let Some(p) = builds.prims.get(&id) else {
            continue;
        };
        let mesh = assets.shapes[&p.shape].clone();
        let mat = material_for(&mut assets, &mut materials, p.color);
        let transform = prim_transform(p);
        match builds
            .entities
            .get(&id)
            .and_then(|e| prims.get_mut(*e).ok())
        {
            Some((mut t, mut m, mut mm)) => {
                *t = transform;
                if m.0 != mesh {
                    m.0 = mesh;
                }
                if mm.0 != mat {
                    mm.0 = mat;
                }
            }
            None => {
                let e = commands
                    .spawn((PrimEntity, Mesh3d(mesh), MeshMaterial3d(mat), transform))
                    .id();
                builds.entities.insert(id, e);
            }
        }
    }
    if let Ok((mut t, mut v)) = selection.single_mut() {
        match editor
            .selected
            .filter(|_| editor.panel == Some(PanelKind::Build))
            .and_then(|id| builds.prims.get(&id))
        {
            Some(p) => {
                *t = prim_transform(p);
                *v = Visibility::Visible;
            }
            None => *v = Visibility::Hidden,
        }
    }
}

/// Pose les avatars sur le relief.
fn ground_avatars(relief: Res<Relief>, mut q: Query<&mut Transform, With<Avatar>>) {
    for mut t in &mut q {
        t.translation.y = relief.height_at(t.translation.x, t.translation.z);
    }
}

/// (Re)construit le corps des avatars dont l'apparence a changé.
fn dress_avatars(
    mut commands: Commands,
    editor: Res<Editor>,
    mut assets: ResMut<EditorAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    q: Query<(Entity, &Avatar, Option<&Dressed>)>,
) {
    for (e, avatar, dressed) in &q {
        let look = if avatar.is_me && editor.look_loaded {
            &editor.my_look
        } else {
            &avatar.look
        };
        if dressed.is_some_and(|d| &d.0 == look) {
            continue;
        }
        let mut m = |c| material_for(&mut assets, &mut materials, c);
        let (skin, hair, shirt, pants) = (m(look.skin), m(look.hair), m(look.shirt), m(look.pants));
        let a = &*assets;
        let b = look.build;
        let mut parts: Vec<(Handle<Mesh>, Handle<StandardMaterial>, Transform)> = vec![
            // Jambes.
            (
                a.limb.clone(),
                pants.clone(),
                Transform::from_xyz(-0.1 * b, 0.40, 0.0).with_scale(Vec3::new(b, 1.0, b)),
            ),
            (
                a.limb.clone(),
                pants.clone(),
                Transform::from_xyz(0.1 * b, 0.40, 0.0).with_scale(Vec3::new(b, 1.0, b)),
            ),
            // Torse et bras.
            (
                a.torso.clone(),
                shirt.clone(),
                Transform::from_xyz(0.0, 1.1, 0.0).with_scale(Vec3::new(b, 0.8, 0.75 * b)),
            ),
            (
                a.limb.clone(),
                shirt.clone(),
                Transform::from_xyz(-0.3 * b, 1.08, 0.0)
                    .with_rotation(Quat::from_rotation_z(-0.12))
                    .with_scale(Vec3::new(b, 0.95, b)),
            ),
            (
                a.limb.clone(),
                shirt,
                Transform::from_xyz(0.3 * b, 1.08, 0.0)
                    .with_rotation(Quat::from_rotation_z(0.12))
                    .with_scale(Vec3::new(b, 0.95, b)),
            ),
            // Tête (le visage regarde vers -Z).
            (a.head.clone(), skin, Transform::from_xyz(0.0, 1.62, 0.0)),
        ];
        match look.hair_style {
            1 => parts.push((
                a.hair_short.clone(),
                hair,
                Transform::from_xyz(0.0, 1.65, 0.03),
            )),
            2 => parts.push((
                a.hair_long.clone(),
                hair,
                Transform::from_xyz(0.0, 1.58, 0.04),
            )),
            3 => {
                parts.push((
                    a.hat_brim.clone(),
                    hair.clone(),
                    Transform::from_xyz(0.0, 1.74, 0.0),
                ));
                parts.push((a.hat_top.clone(), hair, Transform::from_xyz(0.0, 1.86, 0.0)));
            }
            _ => {}
        }
        let mut ec = commands.entity(e);
        ec.despawn_related::<Children>();
        ec.insert(Dressed(look.clone()));
        ec.with_children(|c| {
            c.spawn((
                Transform::from_scale(Vec3::splat(look.height)),
                Visibility::default(),
            ))
            .with_children(|body| {
                for (mesh, mat, t) in parts {
                    body.spawn((Mesh3d(mesh), MeshMaterial3d(mat), t));
                }
            });
        });
    }
}

// ---------------------------------------------------------------------------
// Affichage des panneaux
// ---------------------------------------------------------------------------

fn is_swatch(a: &UiAction) -> bool {
    matches!(
        a,
        UiAction::Color(_)
            | UiAction::Skin(_)
            | UiAction::Hair(_)
            | UiAction::Shirt(_)
            | UiAction::Pants(_)
    )
}

#[allow(clippy::type_complexity)]
fn update_panels(
    editor: Res<Editor>,
    builds: Res<Builds>,
    game: Res<Game>,
    mut panels: Query<(&Panel, &mut Node)>,
    mut buttons: Query<(&UiAction, &Hovered, &mut BackgroundColor, &mut BorderColor)>,
    mut info: Query<&mut Text, With<PanelInfo>>,
    mut help: Query<&mut Visibility, With<HelpText>>,
) {
    if let Ok(mut v) = help.single_mut() {
        let want = if editor.panel.is_some() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *v != want {
            *v = want;
        }
    }
    for (panel, mut node) in &mut panels {
        let display = if editor.panel == Some(panel.0) {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
    }

    let look = &editor.my_look;
    let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let same = |a: [f32; 3], b: [f32; 3]| color_key(a) == color_key(b);
    for (action, hovered, mut bg, mut border) in &mut buttons {
        let active = match *action {
            UiAction::Open(k) => editor.panel == Some(k),
            UiAction::Gizmo(g) => editor.gizmo == g,
            UiAction::Step(s) => close(editor.step, s),
            UiAction::Tool(t) => editor.tool == t,
            UiAction::Brush(b) => close(editor.brush, b),
            UiAction::HairStyle(h) => look.hair_style == h,
            UiAction::Color(c) => same(editor.color, c),
            UiAction::Skin(c) => same(look.skin, c),
            UiAction::Hair(c) => same(look.hair, c),
            UiAction::Shirt(c) => same(look.shirt, c),
            UiAction::Pants(c) => same(look.pants, c),
            _ => false,
        };
        if is_swatch(action) {
            let c = if active {
                Color::WHITE
            } else if hovered.0 {
                Color::srgba(1.0, 1.0, 1.0, 0.6)
            } else {
                Color::srgba(0.0, 0.0, 0.0, 0.5)
            };
            let new = BorderColor::all(c);
            if *border != new {
                *border = new;
            }
        } else {
            let c = if active {
                BTN_ACTIVE
            } else if hovered.0 {
                BTN_HOVER
            } else {
                BTN
            };
            if bg.0 != c {
                bg.0 = c;
            }
        }
    }

    let mut s = String::new();
    match editor.panel {
        Some(PanelKind::Build) => {
            match editor.selected.and_then(|id| builds.prims.get(&id)) {
                Some(p) => {
                    let (yaw, pitch, roll) = Quat::from_array(p.rot).to_euler(EulerRot::YXZ);
                    let owner = game
                        .parcels
                        .get(&p.parcel_id)
                        .and_then(|x| x.owner_name.clone())
                        .unwrap_or_default();
                    s.push_str(&format!(
                        "{} n° {} — parcelle {} ({owner})\n\
                         Position : {:.1} / {:.1} / {:.1}\n\
                         Taille : {:.2} × {:.2} × {:.2}\n\
                         Rotation : {:.0}° / {:.0}° / {:.0}°\n",
                        p.shape.label(),
                        p.id,
                        p.parcel_id,
                        p.pos[0],
                        p.pos[1],
                        p.pos[2],
                        p.scale[0],
                        p.scale[1],
                        p.scale[2],
                        pitch.to_degrees(),
                        yaw.to_degrees(),
                        roll.to_degrees(),
                    ));
                }
                None => s.push_str("Aucun objet choisi.\n"),
            }
            s.push_str(
                "Clic : choisir un objet. Glisser : déplacer (Maj : en hauteur).\n\
                 Suppr : supprimer. F : centrer la caméra. Échap : désélectionner.",
            );
        }
        Some(PanelKind::Terrain) => {
            match editor.brush_at {
                Some(p) => {
                    let id = cadastre::parcel_at(p.x, p.z);
                    let mine = if is_mine(&game, id) {
                        "à vous"
                    } else {
                        "pas à vous"
                    };
                    s.push_str(&format!("Parcelle {id} ({mine}), altitude {:.1} m\n", p.y));
                }
                None => s.push_str("Visez le sol avec la souris.\n"),
            }
            s.push_str("Maintenez le clic gauche sur votre terrain pour le modeler.");
        }
        Some(PanelKind::Avatar) => {
            s.push_str(&format!(
                "Taille : {:.2} m   Carrure : {:.0} %\nLes autres joueurs voient vos changements en direct.",
                1.8 * look.height,
                look.build * 100.0
            ));
        }
        None => {}
    }
    if !editor.hint.is_empty() {
        s = format!("{}\n\n{s}", editor.hint);
    }
    for mut t in &mut info {
        if t.0 != s {
            t.0.clone_from(&s);
        }
    }
}
