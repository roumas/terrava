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
    #[serde(default)]
    pub appearance: Appearance,
}

// ---------------------------------------------------------------------------
// Construction, terrain et apparence
// ---------------------------------------------------------------------------

/// Formes de base (« prims ») qu'on peut créer avec l'outil de construction.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum PrimShape {
    Cube,
    Sphere,
    Cylinder,
    Cone,
    Torus,
}

impl PrimShape {
    pub const ALL: [PrimShape; 5] = [
        PrimShape::Cube,
        PrimShape::Sphere,
        PrimShape::Cylinder,
        PrimShape::Cone,
        PrimShape::Torus,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PrimShape::Cube => "Cube",
            PrimShape::Sphere => "Sphère",
            PrimShape::Cylinder => "Cylindre",
            PrimShape::Cone => "Cône",
            PrimShape::Torus => "Tore",
        }
    }
}

pub const PRIM_MIN_SCALE: f32 = 0.05;
pub const PRIM_MAX_SCALE: f32 = 16.0;
pub const PRIM_MIN_ALT: f32 = -10.0;
pub const PRIM_MAX_ALT: f32 = 80.0;

/// Objet construit sur une parcelle.
///
/// Repère : celui du client 3D, Y vers le haut. `pos[0]` et `pos[2]`
/// correspondent aux coordonnées x et y du sol (comme les avatars), `pos[1]`
/// est l'altitude.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Prim {
    pub id: i64,
    pub parcel_id: i64,
    pub owner_id: i64,
    pub shape: PrimShape,
    pub pos: [f32; 3],
    /// Quaternion (x, y, z, w).
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    /// Couleur sRGB, composantes entre 0 et 1.
    pub color: [f32; 3],
}

impl Prim {
    /// Ramène les valeurs dans des bornes raisonnables (le serveur ne fait
    /// pas confiance au client).
    pub fn sanitize(&mut self) {
        let finite = |v: f32, d: f32| if v.is_finite() { v } else { d };
        for s in &mut self.scale {
            *s = finite(*s, 1.0).clamp(PRIM_MIN_SCALE, PRIM_MAX_SCALE);
        }
        for c in &mut self.color {
            *c = finite(*c, 0.8).clamp(0.0, 1.0);
        }
        self.pos[1] = finite(self.pos[1], 0.0).clamp(PRIM_MIN_ALT, PRIM_MAX_ALT);
        let r = self.rot.map(|v| finite(v, 0.0));
        let n = r.iter().map(|v| v * v).sum::<f32>().sqrt();
        self.rot = if n > 1e-4 {
            r.map(|v| v / n)
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
    }
}

/// Outils de terraformage.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TerraformTool {
    Raise,
    Lower,
    Smooth,
    Flatten,
}

/// Relief complet d'une parcelle (voir `terrain`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TerrainPatch {
    pub parcel_id: i64,
    pub heights: Vec<f32>,
}

/// Apparence d'un avatar (couleurs sRGB entre 0 et 1).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Appearance {
    pub skin: [f32; 3],
    pub hair: [f32; 3],
    pub shirt: [f32; 3],
    pub pants: [f32; 3],
    /// Taille relative (1 = 1,80 m).
    pub height: f32,
    /// Corpulence relative.
    pub build: f32,
    /// 0 : chauve, 1 : cheveux courts, 2 : cheveux longs, 3 : chapeau.
    pub hair_style: u8,
}

impl Default for Appearance {
    fn default() -> Self {
        Appearance {
            skin: [0.93, 0.76, 0.62],
            hair: [0.30, 0.20, 0.12],
            shirt: [0.95, 0.45, 0.20],
            pants: [0.20, 0.25, 0.40],
            height: 1.0,
            build: 1.0,
            hair_style: 1,
        }
    }
}

impl Appearance {
    pub const MIN_HEIGHT: f32 = 0.8;
    pub const MAX_HEIGHT: f32 = 1.2;
    pub const MIN_BUILD: f32 = 0.7;
    pub const MAX_BUILD: f32 = 1.4;
    pub const HAIR_STYLES: u8 = 4;

    pub fn sanitize(&mut self) {
        for c in [
            &mut self.skin,
            &mut self.hair,
            &mut self.shirt,
            &mut self.pants,
        ] {
            for v in c.iter_mut() {
                *v = if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.5
                };
            }
        }
        let fix = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { 1.0 };
        self.height = fix(self.height, Self::MIN_HEIGHT, Self::MAX_HEIGHT);
        self.build = fix(self.build, Self::MIN_BUILD, Self::MAX_BUILD);
        self.hair_style %= Self::HAIR_STYLES;
    }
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
    /// Créer un objet. Il appartient à la parcelle sous `pos`, qui doit être
    /// louée par le joueur.
    CreatePrim {
        shape: PrimShape,
        pos: [f32; 3],
        rot: [f32; 4],
        scale: [f32; 3],
        color: [f32; 3],
    },
    /// Déplacer, tourner, étirer ou recolorer un objet existant.
    UpdatePrim {
        prim: Prim,
    },
    DeletePrim {
        id: i64,
    },
    /// Un coup de pinceau de terraformage centré en (x, y).
    Terraform {
        tool: TerraformTool,
        x: f32,
        y: f32,
        radius: f32,
    },
    SetAppearance {
        appearance: Appearance,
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
    /// État complet des constructions et du relief, envoyé à l'arrivée.
    WorldState {
        prims: Vec<Prim>,
        terrain: Vec<TerrainPatch>,
        appearance: Appearance,
    },
    /// Objet créé ou modifié (par n'importe quel joueur).
    PrimUpdated {
        prim: Prim,
    },
    PrimDeleted {
        id: i64,
    },
    Terrain {
        patch: TerrainPatch,
    },
}
