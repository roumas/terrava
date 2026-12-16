//! Paysage réaliste : relief texturé, eau, ciel physique avec cycle
//! jour/nuit, soleil et lune, ombres, brouillard, arbres, rochers et herbe.
//!
//! Tout est généré par le programme (aucune image ni modèle externe) : les
//! textures de détail sont du bruit calculé au démarrage, les arbres sont
//! des maillages construits à partir de formes simples.
//!
//! Le relief de la région vient de [`terrava::terrain::Heightmap`], partagée
//! avec le serveur. Après un terraformage, mettre `TerrainDirty.0 = true` :
//! le maillage du sol est reconstruit et les objets posés au sol suivent.

use std::f32::consts::TAU;

use bevy::{
    asset::RenderAssetUsages,
    camera::{Exposure, Hdr},
    core_pipeline::tonemapping::Tonemapping,
    image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor},
    light::{
        Atmosphere, AtmosphereEnvironmentMapLight, CascadeShadowConfigBuilder, NotShadowCaster,
        SunDisk, atmosphere::ScatteringMedium, light_consts::lux,
    },
    math::Affine2,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    pbr::{AtmosphereSettings, DistanceFog, FogFalloff},
    post_process::bloom::Bloom,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use terrava::{
    cadastre::{PARCEL_SIZE, WORLD_SIZE},
    terrain::{self, Heightmap, TERRAIN_RES, TERRAIN_STEP, WATER_LEVEL},
};

use crate::Game;

/// Relief de la région (copie locale de celui du serveur).
#[derive(Resource, Default)]
pub struct TerrainMap(pub Heightmap);

impl TerrainMap {
    pub fn height_at(&self, x: f32, y: f32) -> f32 {
        self.0.height_at(x, y)
    }
}

/// À mettre à `true` après une modification de [`TerrainMap`].
#[derive(Resource, Default)]
pub struct TerrainDirty(pub bool);

/// Entité à garder posée sur le sol (sa hauteur suit le relief).
#[derive(Component)]
pub struct Grounded;

/// Comme [`Grounded`], mais recalé seulement quand le relief change
/// (herbe, rochers : il y en a beaucoup).
#[derive(Component)]
pub struct GroundedStatic {
    /// Décalage vertical par rapport au sol.
    pub offset: f32,
}

/// Heure du ciel, en heures (0..24).
#[derive(Resource)]
pub struct SkyClock {
    pub hours: f32,
    /// Avance manuelle (touche F1), ajoutée à l'heure du serveur.
    pub offset: f32,
    /// Heure imposée (tests, captures d'écran).
    pub forced: Option<f32>,
}

/// Contour de parcelle (touche P pour les masquer).
#[derive(Component)]
pub struct ParcelBorder;

#[derive(Component)]
struct RegionTerrain;

#[derive(Component)]
struct Sun;

#[derive(Component)]
struct Moon;

#[derive(Component)]
struct Water;

#[derive(Component)]
struct Stars;

pub struct SceneryPlugin;

impl Plugin for SceneryPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(TerrainMap::default())
            .insert_resource(TerrainDirty::default())
            .insert_resource(SkyClock {
                hours: 10.0,
                offset: 0.0,
                forced: None,
            })
            .insert_resource(GlobalAmbientLight {
                color: Color::srgb(0.6, 0.7, 1.0),
                brightness: 60.0,
                ..default()
            })
            .insert_resource(ClearColor(Color::BLACK))
            .add_systems(Startup, setup_scenery)
            .add_systems(
                Update,
                (
                    configure_camera,
                    day_night,
                    animate_water,
                    rebuild_terrain,
                    snap_grounded,
                    toggle_borders,
                ),
            );
    }
}

// ---------------------------------------------------------------------------
// Couleurs du sol
// ---------------------------------------------------------------------------

fn lin(r: f32, g: f32, b: f32) -> Vec3 {
    let c = Color::srgb(r, g, b).to_linear();
    Vec3::new(c.red, c.green, c.blue)
}

/// Distance au bord de parcelle le plus proche (les allées).
fn distance_to_path(x: f32, y: f32) -> f32 {
    let fx = x.rem_euclid(PARCEL_SIZE);
    let fy = y.rem_euclid(PARCEL_SIZE);
    fx.min(PARCEL_SIZE - fx).min(fy).min(PARCEL_SIZE - fy)
}

/// Couleur du sol en un point : herbe (plus ou moins sèche), terre des
/// allées, sable près de l'eau, roche sur les pentes, neige en altitude.
fn ground_color(x: f32, y: f32, h: f32, normal_y: f32) -> Vec3 {
    let n1 = terrain::fbm(x / 40.0, y / 40.0, 3, 71) * 0.5 + 0.5;
    let n2 = terrain::fbm(x / 9.0, y / 9.0, 2, 83) * 0.5 + 0.5;
    let lush = lin(0.25, 0.40, 0.13);
    let dry = lin(0.50, 0.50, 0.24);
    let dark = lin(0.17, 0.30, 0.10);
    let mut c = lush
        .lerp(dry, smooth(0.45, 0.85, n1))
        .lerp(dark, smooth(0.55, 0.95, n2) * 0.6);

    let inside = terrain::distance_outside(x, y) <= 0.0;
    if inside {
        // Allées de terre battue entre les parcelles.
        let d = distance_to_path(x, y) + (n2 - 0.5) * 1.2;
        let dirt = lin(0.42, 0.33, 0.22).lerp(lin(0.50, 0.42, 0.30), n2);
        c = c.lerp(dirt, 1.0 - smooth(0.9, 2.0, d));
    }
    // Sable sur les plages.
    let sand = lin(0.80, 0.72, 0.53).lerp(lin(0.70, 0.62, 0.45), n2);
    c = c.lerp(
        sand,
        1.0 - smooth(WATER_LEVEL + 0.8, WATER_LEVEL + 2.5 + n1, h),
    );
    // Sous l'eau : sable mouillé plus sombre.
    c = c.lerp(
        lin(0.40, 0.36, 0.26),
        1.0 - smooth(WATER_LEVEL - 2.0, WATER_LEVEL, h),
    );
    // Roche sur les pentes fortes et en altitude.
    let rock = lin(0.42, 0.40, 0.37).lerp(lin(0.55, 0.52, 0.48), n1);
    let steep = 1.0 - smooth(0.70, 0.86, normal_y);
    let high = smooth(70.0, 120.0, h + n1 * 20.0);
    c = c.lerp(rock, steep.max(high * 0.8));
    // Neige sur les sommets.
    let snow = smooth(135.0, 150.0, h + n2 * 15.0) * smooth(0.55, 0.75, normal_y);
    c.lerp(lin(0.92, 0.93, 0.96), snow)
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---------------------------------------------------------------------------
// Maillages du sol
// ---------------------------------------------------------------------------

/// Construit un maillage de grille : `n × n` sommets espacés de `step`, à
/// partir de `origin`. `skip` permet de trouer la grille (cases ignorées).
fn grid_mesh(
    n: usize,
    step: f32,
    origin: Vec2,
    height: impl Fn(f32, f32) -> f32,
    skip: impl Fn(Vec2) -> bool,
) -> Mesh {
    let mut heights = Vec::with_capacity(n * n);
    for j in 0..n {
        for i in 0..n {
            let p = origin + Vec2::new(i as f32, j as f32) * step;
            heights.push(height(p.x, p.y));
        }
    }
    let h = |i: usize, j: usize| heights[j.min(n - 1) * n + i.min(n - 1)];
    let mut positions = Vec::with_capacity(n * n);
    let mut normals = Vec::with_capacity(n * n);
    let mut uvs = Vec::with_capacity(n * n);
    let mut colors = Vec::with_capacity(n * n);
    for j in 0..n {
        for i in 0..n {
            let p = origin + Vec2::new(i as f32, j as f32) * step;
            let y = h(i, j);
            let dx = h(i + 1, j) - h(i.saturating_sub(1), j);
            let dz = h(i, j + 1) - h(i, j.saturating_sub(1));
            let normal = Vec3::new(-dx, 2.0 * step, -dz).normalize();
            positions.push([p.x, y, p.y]);
            normals.push(normal.to_array());
            uvs.push([p.x / 6.0, p.y / 6.0]);
            let c = ground_color(p.x, p.y, y, normal.y);
            colors.push([c.x, c.y, c.z, 1.0]);
        }
    }
    let mut indices = Vec::with_capacity((n - 1) * (n - 1) * 6);
    for j in 0..n - 1 {
        for i in 0..n - 1 {
            let center = origin + Vec2::new(i as f32 + 0.5, j as f32 + 0.5) * step;
            if skip(center) {
                continue;
            }
            let a = (j * n + i) as u32;
            let b = a + 1;
            let c = a + n as u32;
            let d = c + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    let _ = mesh.generate_tangents();
    mesh
}

fn region_mesh(map: &Heightmap) -> Mesh {
    grid_mesh(
        TERRAIN_RES,
        TERRAIN_STEP,
        Vec2::ZERO,
        |x, y| map.height_at(x, y),
        |_| false,
    )
}

/// Bordure d'une parcelle : un ruban posé sur le relief, le long des
/// limites (couleur selon le locataire, voir `Assets3d`).
pub fn parcel_border_mesh(map: &Heightmap, id: i64) -> Mesh {
    let (gx, gy) = terrava::cadastre::grid_coords(id);
    let x0 = gx as f32 * PARCEL_SIZE + 1.6;
    let y0 = gy as f32 * PARCEL_SIZE + 1.6;
    let size = PARCEL_SIZE - 3.2;
    let width = 0.22;
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    let corners = [
        Vec2::new(x0, y0),
        Vec2::new(x0 + size, y0),
        Vec2::new(x0 + size, y0 + size),
        Vec2::new(x0, y0 + size),
    ];
    for k in 0..4 {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        let dir = (b - a).normalize();
        let inward = Vec2::new(-dir.y, dir.x);
        let steps = (size / 2.0) as usize;
        let base = positions.len() as u32;
        for s in 0..=steps {
            let p = a + (b - a) * (s as f32 / steps as f32);
            for q in [p, p + inward * width] {
                positions.push([q.x, map.height_at(q.x, q.y) + 0.06, q.y]);
            }
        }
        for s in 0..steps as u32 {
            let i = base + s * 2;
            indices.extend_from_slice(&[i, i + 1, i + 2, i + 1, i + 3, i + 2]);
        }
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

/// Matériau translucide des bordures de parcelle.
pub fn border_material(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color.with_alpha(0.3),
        emissive: (color.to_linear() * 0.1).into(),
        alpha_mode: AlphaMode::Blend,
        unlit: false,
        double_sided: true,
        cull_mode: None,
        ..default()
    }
}

// ---------------------------------------------------------------------------
// Textures générées
// ---------------------------------------------------------------------------

/// Bruit de valeur périodique (pour des textures qui se répètent sans
/// raccord visible).
fn tile_noise(x: f32, y: f32, period: i32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (tx, ty) = (x - x0, y - y0);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let h = |i: i32, j: i32| {
        let (i, j) = (i.rem_euclid(period), j.rem_euclid(period));
        let mut v =
            (i as u32).wrapping_mul(0x27d4_eb2d) ^ (j as u32).wrapping_mul(0x1656_67b1) ^ seed;
        v ^= v >> 15;
        v = v.wrapping_mul(0x2c1b_3c6d);
        v ^= v >> 12;
        (v & 0xffff) as f32 / 65535.0
    };
    let (i, j) = (x0 as i32, y0 as i32);
    let a = h(i, j) + (h(i + 1, j) - h(i, j)) * sx;
    let b = h(i, j + 1) + (h(i + 1, j + 1) - h(i, j + 1)) * sx;
    a + (b - a) * sy
}

fn tile_fbm(u: f32, v: f32, base: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm) = (0.0, 1.0, 0.0);
    for o in 0..octaves {
        let p = base << o;
        sum += tile_noise(u * p as f32, v * p as f32, p, seed + o * 31) * amp;
        norm += amp;
        amp *= 0.55;
    }
    sum / norm
}

fn repeat_sampler() -> ImageSampler {
    let mut d = ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    };
    d.set_anisotropic_filter(8);
    ImageSampler::Descriptor(d)
}

/// Fabrique une texture couleur + une carte de normales à partir d'un
/// champ de hauteur périodique `f(u, v)` (u, v dans 0..1).
fn make_textures(
    size: u32,
    f: impl Fn(f32, f32) -> f32,
    shade: impl Fn(f32) -> [f32; 3],
    bump: f32,
) -> (Image, Image) {
    let n = size as usize;
    let mut hm = vec![0.0f32; n * n];
    for j in 0..n {
        for i in 0..n {
            hm[j * n + i] = f(i as f32 / size as f32, j as f32 / size as f32);
        }
    }
    let at = |i: isize, j: isize| {
        hm[(j.rem_euclid(n as isize) as usize) * n + i.rem_euclid(n as isize) as usize]
    };
    let mut color = Vec::with_capacity(n * n * 4);
    let mut normal = Vec::with_capacity(n * n * 4);
    for j in 0..n as isize {
        for i in 0..n as isize {
            let h = at(i, j);
            let c = shade(h);
            for k in c {
                color.push((k.clamp(0.0, 1.0) * 255.0) as u8);
            }
            color.push(255);
            let dx = (at(i + 1, j) - at(i - 1, j)) * bump;
            let dy = (at(i, j + 1) - at(i, j - 1)) * bump;
            let nv = Vec3::new(-dx, -dy, 1.0).normalize();
            for k in [nv.x, nv.y, nv.z] {
                normal.push(((k * 0.5 + 0.5) * 255.0) as u8);
            }
            normal.push(255);
        }
    }
    let extent = Extent3d {
        width: size,
        height: size,
        depth_or_array_layers: 1,
    };
    let mut c = Image::new(
        extent,
        TextureDimension::D2,
        color,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    c.sampler = repeat_sampler();
    let mut nm = Image::new(
        extent,
        TextureDimension::D2,
        normal,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    );
    nm.sampler = repeat_sampler();
    (c, nm)
}

// ---------------------------------------------------------------------------
// Végétation et rochers
// ---------------------------------------------------------------------------

/// Petit générateur pseudo-aléatoire déterministe.
struct Rng(u32);

impl Rng {
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
}

/// Colore tout un maillage et déforme ses sommets avec du bruit.
fn paint(mut mesh: Mesh, color: impl Fn(Vec3) -> Vec3, wobble: f32, seed: u32) -> Mesh {
    let Some(VertexAttributeValues::Float32x3(pos)) = mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    else {
        return mesh;
    };
    let mut colors = Vec::with_capacity(pos.len());
    for p in pos.iter_mut() {
        let v = Vec3::from_array(*p);
        let n = terrain::value_noise(v.x * 2.1 + v.y, v.z * 2.1 - v.y, seed);
        let v = v + v.normalize_or_zero() * n * wobble;
        *p = v.to_array();
        let c = color(v);
        colors.push([c.x, c.y, c.z, 1.0]);
    }
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.compute_normals();
    mesh
}

fn merge(parts: Vec<Mesh>) -> Mesh {
    let mut it = parts.into_iter();
    let mut out = it.next().expect("au moins une pièce");
    for m in it {
        out.merge(&m).expect("attributs compatibles");
    }
    out
}

fn trunk(height: f32, radius: f32) -> Mesh {
    let m = Cylinder::new(radius, height)
        .mesh()
        .resolution(7)
        .build()
        .with_duplicated_vertices();
    paint(
        m.with_removed_attribute(Mesh::ATTRIBUTE_UV_0)
            .transformed_by(Transform::from_xyz(0.0, height / 2.0, 0.0)),
        |_| lin(0.30, 0.22, 0.15),
        0.0,
        1,
    )
}

/// Sapin : tronc et plusieurs étages de branches.
fn conifer(seed: u32) -> Mesh {
    let mut rng = Rng(seed * 7919 + 3);
    let h = rng.range(9.0, 13.0);
    let mut parts = vec![trunk(h * 0.35, 0.25)];
    let layers = 5;
    for k in 0..layers {
        let t = k as f32 / layers as f32;
        let r = (1.0 - t) * 2.6 + 0.5;
        let cone_h = h * 0.32;
        let y = h * 0.22 + t * h * 0.62;
        let m = Cone::new(r, cone_h)
            .mesh()
            .resolution(9)
            .build()
            .with_duplicated_vertices()
            .with_removed_attribute(Mesh::ATTRIBUTE_UV_0)
            .transformed_by(Transform::from_xyz(0.0, y + cone_h / 2.0, 0.0));
        let shade = rng.range(0.85, 1.1);
        parts.push(paint(
            m,
            move |p| {
                lin(0.10, 0.24, 0.12).lerp(lin(0.16, 0.32, 0.15), (p.y / h).clamp(0.0, 1.0)) * shade
            },
            0.25,
            seed + k,
        ));
    }
    merge(parts)
}

/// Feuillu : tronc et une couronne de boules de feuillage.
fn broadleaf(seed: u32) -> Mesh {
    let mut rng = Rng(seed * 104_729 + 11);
    let h = rng.range(6.0, 9.0);
    let mut parts = vec![trunk(h * 0.6, 0.28)];
    let tint = rng.range(0.0, 1.0);
    for k in 0..6 {
        let r = rng.range(1.6, 2.6);
        let a = rng.range(0.0, TAU);
        let d = if k == 0 { 0.0 } else { rng.range(1.0, 2.2) };
        let y = h * 0.62 + rng.range(-0.6, 1.6) + if k == 0 { 1.0 } else { 0.0 };
        let m = Sphere::new(r)
            .mesh()
            .ico(2)
            .expect("icosphère")
            .with_removed_attribute(Mesh::ATTRIBUTE_UV_0)
            .transformed_by(Transform::from_xyz(a.cos() * d, y, a.sin() * d));
        let base = lin(0.16, 0.33, 0.10).lerp(lin(0.30, 0.40, 0.12), tint);
        parts.push(paint(
            m,
            move |p| base * (0.65 + 0.45 * ((p.y - h * 0.4) / (h * 0.8)).clamp(0.0, 1.0)),
            0.55,
            seed * 13 + k,
        ));
    }
    merge(parts)
}

fn rock(seed: u32) -> Mesh {
    let m = Sphere::new(1.0)
        .mesh()
        .ico(2)
        .expect("icosphère")
        .with_duplicated_vertices()
        .with_removed_attribute(Mesh::ATTRIBUTE_UV_0)
        .transformed_by(Transform::from_scale(Vec3::new(1.3, 0.7, 1.0)));
    paint(
        m,
        move |p| lin(0.40, 0.38, 0.35) * (0.8 + 0.3 * (p.y + 0.5)),
        0.35,
        seed,
    )
}

/// Touffe d'herbe : quelques brins en triangles.
fn grass_tuft(seed: u32) -> Mesh {
    let mut rng = Rng(seed * 31 + 5);
    let mut positions = Vec::new();
    let mut colors = Vec::new();
    for _ in 0..9 {
        let a = rng.range(0.0, TAU);
        let r = rng.range(0.0, 0.35);
        let base = Vec3::new(a.cos() * r, 0.0, a.sin() * r);
        let side = rng.range(0.0, TAU);
        let w = Vec3::new(side.cos(), 0.0, side.sin()) * 0.05;
        let lean = Vec3::new(rng.range(-0.25, 0.25), 0.0, rng.range(-0.25, 0.25));
        let tip = base + lean * 0.6 + Vec3::Y * rng.range(0.18, 0.42);
        let dark = lin(0.20, 0.32, 0.10);
        let light = lin(0.45, 0.58, 0.22).lerp(lin(0.62, 0.60, 0.30), rng.f() * 0.5);
        for (p, c) in [(base - w, dark), (base + w, dark), (tip, light)] {
            positions.push(p.to_array());
            colors.push([c.x, c.y, c.z, 1.0]);
        }
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
}

// ---------------------------------------------------------------------------
// Mise en place
// ---------------------------------------------------------------------------

/// Taille du paysage extérieur (carré centré sur la région).
const OUTER_SIZE: f32 = 4096.0;
const OUTER_STEP: f32 = 16.0;
/// Côté du plan d'eau (jusqu'à l'horizon).
const WATER_SIZE: f32 = 60_000.0;

fn setup_scenery(
    mut commands: Commands,
    map: Res<TerrainMap>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut media: ResMut<Assets<ScatteringMedium>>,
) {
    // --- Sol -------------------------------------------------------------
    let (ground_tex, ground_nrm) = make_textures(
        512,
        |u, v| {
            let grain = tile_fbm(u, v, 64, 3, 9);
            let clumps = tile_fbm(u, v, 8, 3, 4);
            grain * 0.6 + clumps * 0.4
        },
        |h| {
            let k = 0.70 + h * 0.55;
            [k, k * 0.98, k * 0.93]
        },
        6.0,
    );
    let ground = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(images.add(ground_tex)),
        normal_map_texture: Some(images.add(ground_nrm)),
        perceptual_roughness: 0.95,
        reflectance: 0.2,
        ..default()
    });
    commands.spawn((
        Mesh3d(meshes.add(region_mesh(&map.0))),
        MeshMaterial3d(ground.clone()),
        RegionTerrain,
    ));

    // Paysage autour de la région (troué au milieu).
    let n = (OUTER_SIZE / OUTER_STEP) as usize + 1;
    let origin = Vec2::splat(WORLD_SIZE / 2.0 - OUTER_SIZE / 2.0);
    let outer = grid_mesh(n, OUTER_STEP, origin, terrain::base_height, |c| {
        let m = OUTER_STEP / 2.0;
        c.x > m && c.y > m && c.x < WORLD_SIZE - m && c.y < WORLD_SIZE - m
    });
    commands.spawn((
        Mesh3d(meshes.add(outer)),
        MeshMaterial3d(ground),
        NotShadowCaster,
    ));
    // Une jupe sous la région, pour boucher les petites fentes au raccord.
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(WORLD_SIZE, 1.0, WORLD_SIZE))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.25, 0.30, 0.15),
            perceptual_roughness: 1.0,
            ..default()
        })),
        Transform::from_xyz(WORLD_SIZE / 2.0, 0.0, WORLD_SIZE / 2.0),
        NotShadowCaster,
    ));

    // --- Eau ---------------------------------------------------------------
    let (_, water_nrm) = make_textures(
        256,
        |u, v| tile_fbm(u, v, 4, 4, 17) * 0.7 + tile_fbm(u, v, 16, 2, 29) * 0.3,
        |_| [1.0; 3],
        14.0,
    );
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(WATER_SIZE, WATER_SIZE))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgba(0.05, 0.18, 0.22, 0.82),
            normal_map_texture: Some(images.add(water_nrm)),
            perceptual_roughness: 0.06,
            reflectance: 0.6,
            alpha_mode: AlphaMode::Blend,
            uv_transform: Affine2::from_scale(Vec2::splat(WATER_SIZE / 24.0)),
            ..default()
        })),
        Transform::from_xyz(WORLD_SIZE / 2.0, WATER_LEVEL, WORLD_SIZE / 2.0),
        NotShadowCaster,
        Water,
    ));

    // --- Ciel, soleil, lune -------------------------------------------------
    commands.spawn(Atmosphere::earth(media.add(ScatteringMedium::default())));
    commands.spawn((
        DirectionalLight {
            illuminance: lux::RAW_SUNLIGHT,
            shadow_maps_enabled: true,
            ..default()
        },
        SunDisk::EARTH,
        CascadeShadowConfigBuilder {
            num_cascades: 4,
            first_cascade_far_bound: 12.0,
            maximum_distance: 350.0,
            ..default()
        }
        .build(),
        Transform::default(),
        Sun,
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 0.0,
            color: Color::srgb(0.75, 0.82, 1.0),
            shadow_maps_enabled: false,
            ..default()
        },
        SunDisk {
            angular_size: 0.03,
            intensity: 40.0,
        },
        Transform::default(),
        Moon,
    ));

    // Étoiles : de petits points lumineux sur une grande sphère, visibles
    // seulement quand le ciel s'assombrit.
    let mut rng = Rng(424_242);
    let star_mesh = meshes.add(Sphere::new(1.0).mesh().ico(0).expect("icosphère"));
    let star_mat = materials.add(StandardMaterial {
        // Couleur au-delà de 1 : reste visible malgré l'exposition de nuit.
        base_color: Color::LinearRgba(LinearRgba::rgb(60.0, 60.0, 66.0)),
        unlit: true,
        fog_enabled: false,
        ..default()
    });
    commands
        .spawn((
            Transform::from_xyz(WORLD_SIZE / 2.0, 0.0, WORLD_SIZE / 2.0),
            Visibility::Hidden,
            Stars,
        ))
        .with_children(|p| {
            for _ in 0..1800 {
                let z = rng.range(-1.0, 1.0);
                let a = rng.range(0.0, TAU);
                let r = (1.0 - z * z).sqrt();
                let dir = Vec3::new(r * a.cos(), z, r * a.sin());
                p.spawn((
                    Mesh3d(star_mesh.clone()),
                    MeshMaterial3d(star_mat.clone()),
                    Transform::from_translation(dir * 2500.0)
                        .with_scale(Vec3::splat(rng.range(2.5, 6.5))),
                    NotShadowCaster,
                ));
            }
        });

    // --- Arbres et rochers autour de la région -----------------------------
    let leaf_mat = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 0.85,
        reflectance: 0.3,
        ..default()
    });
    let conifers: Vec<Handle<Mesh>> = (0..4).map(|s| meshes.add(conifer(s))).collect();
    let broadleaves: Vec<Handle<Mesh>> = (0..4).map(|s| meshes.add(broadleaf(s))).collect();
    let rocks: Vec<Handle<Mesh>> = (0..3).map(|s| meshes.add(rock(s + 50))).collect();
    let mut rng = Rng(98_765);
    let mut placed = 0;
    let mut tries = 0;
    while placed < 3500 && tries < 60_000 {
        tries += 1;
        let x = rng.range(-700.0, WORLD_SIZE + 700.0);
        let y = rng.range(-700.0, WORLD_SIZE + 700.0);
        let d = terrain::distance_outside(x, y);
        if d < 6.0 {
            continue;
        }
        let h = terrain::base_height(x, y);
        if h < WATER_LEVEL + 1.5 || h > 110.0 {
            continue;
        }
        // Forêts : densité selon un bruit, plus dense en s'éloignant.
        let forest = terrain::fbm(x / 140.0, y / 140.0, 3, 91) * 0.5 + 0.5;
        if rng.f() > smooth(0.35, 0.7, forest) * smooth(0.0, 60.0, d).max(0.25) {
            continue;
        }
        let near_lin = (x - x.round()).abs(); // juste pour varier
        let pick = (rng.f() * 4.0) as usize % 4;
        let mesh = if h > 40.0 || rng.f() < 0.45 + near_lin * 0.0 {
            conifers[pick].clone()
        } else {
            broadleaves[pick].clone()
        };
        let s = rng.range(0.75, 1.35);
        commands.spawn((
            Mesh3d(mesh),
            MeshMaterial3d(leaf_mat.clone()),
            Transform::from_xyz(x, h - 0.3, y)
                .with_rotation(Quat::from_rotation_y(rng.range(0.0, TAU)))
                .with_scale(Vec3::splat(s)),
        ));
        placed += 1;
    }
    for _ in 0..400 {
        let x = rng.range(-500.0, WORLD_SIZE + 500.0);
        let y = rng.range(-500.0, WORLD_SIZE + 500.0);
        if terrain::distance_outside(x, y) < 4.0 {
            continue;
        }
        let h = terrain::base_height(x, y);
        if h < WATER_LEVEL - 1.0 {
            continue;
        }
        commands.spawn((
            Mesh3d(rocks[(rng.f() * 3.0) as usize % 3].clone()),
            MeshMaterial3d(leaf_mat.clone()),
            Transform::from_xyz(x, h, y)
                .with_rotation(Quat::from_rotation_y(rng.range(0.0, TAU)))
                .with_scale(Vec3::splat(rng.range(0.5, 2.5))),
        ));
    }

    // --- Herbe et cailloux dans la région ----------------------------------
    // Le long des allées et en bordure de parcelle, pour ne pas gêner les
    // constructions au milieu.
    let tufts: Vec<Handle<Mesh>> = (0..4).map(|s| meshes.add(grass_tuft(s))).collect();
    let grass_mat = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 0.9,
        // Brins visibles des deux côtés, éclairés comme le sol.
        double_sided: false,
        cull_mode: None,
        diffuse_transmission: 0.3,
        ..default()
    });
    let mut count = 0;
    while count < 9000 {
        let x = rng.range(0.0, WORLD_SIZE);
        let y = rng.range(0.0, WORLD_SIZE);
        let d = distance_to_path(x, y);
        if d < 2.2 || rng.f() > 1.0 - smooth(3.0, 10.0, d) * 0.85 {
            continue;
        }
        count += 1;
        commands.spawn((
            Mesh3d(tufts[count % 4].clone()),
            MeshMaterial3d(grass_mat.clone()),
            Transform::from_xyz(x, map.height_at(x, y), y)
                .with_rotation(Quat::from_rotation_y(rng.range(0.0, TAU)))
                .with_scale(Vec3::splat(rng.range(0.7, 1.4))),
            NotShadowCaster,
            GroundedStatic { offset: 0.0 },
        ));
    }
    for _ in 0..120 {
        let x = rng.range(0.0, WORLD_SIZE);
        let y = rng.range(0.0, WORLD_SIZE);
        if distance_to_path(x, y) > 2.5 {
            continue;
        }
        commands.spawn((
            Mesh3d(rocks[(rng.f() * 3.0) as usize % 3].clone()),
            MeshMaterial3d(leaf_mat.clone()),
            Transform::from_xyz(x, map.height_at(x, y), y)
                .with_rotation(Quat::from_rotation_y(rng.range(0.0, TAU)))
                .with_scale(Vec3::splat(rng.range(0.15, 0.45))),
            GroundedStatic { offset: -0.05 },
        ));
    }
}

/// Ajoute à la caméra le ciel physique, l'exposition, le bloom, le
/// brouillard et une distance de vue suffisante pour l'horizon.
fn configure_camera(mut commands: Commands, cams: Query<Entity, Added<Camera3d>>) {
    for cam in &cams {
        commands.entity(cam).insert((
            Hdr,
            AtmosphereSettings::default(),
            AtmosphereEnvironmentMapLight::default(),
            Exposure::SUNLIGHT,
            Tonemapping::TonyMcMapface,
            Bloom::NATURAL,
            DistanceFog {
                color: Color::srgba(0.70, 0.78, 0.88, 1.0),
                directional_light_color: Color::srgba(1.0, 0.92, 0.75, 0.4),
                directional_light_exponent: 20.0,
                falloff: FogFalloff::from_visibility_colors(
                    7000.0,
                    Color::srgb(0.35, 0.48, 0.65),
                    Color::srgb(0.80, 0.85, 0.92),
                ),
            },
            Projection::Perspective(PerspectiveProjection {
                far: 40_000.0,
                near: 0.1,
                ..default()
            }),
        ));
    }
}

// ---------------------------------------------------------------------------
// Mises à jour
// ---------------------------------------------------------------------------

fn day_night(
    keys: Res<ButtonInput<KeyCode>>,
    game: Res<Game>,
    time: Res<Time>,
    mut clock: ResMut<SkyClock>,
    mut sun: Query<(&mut DirectionalLight, &mut Transform), (With<Sun>, Without<Moon>)>,
    mut moon: Query<(&mut DirectionalLight, &mut Transform), (With<Moon>, Without<Sun>)>,
    mut cams: Query<(&mut Exposure, Option<&mut DistanceFog>), With<Camera3d>>,
    mut stars: Query<(&mut Visibility, &mut Transform), (With<Stars>, Without<Sun>, Without<Moon>)>,
) {
    if keys.just_pressed(KeyCode::F1) {
        clock.offset = (clock.offset + 1.0) % 24.0;
    }
    if keys.pressed(KeyCode::F2) {
        clock.offset = (clock.offset + time.delta_secs() * 3.0) % 24.0;
    }
    // Heure du serveur (secondes de jeu) ; avant la connexion, matinée.
    let server = if game.game_time > 0 {
        (game.game_time % 86_400) as f32 / 3600.0
    } else {
        10.0
    };
    let target = clock.forced.unwrap_or((server + clock.offset) % 24.0);
    if clock.forced.is_some() {
        clock.hours = target;
    }
    // Glissement doux vers l'heure visée (passage de minuit compris).
    let mut diff = target - clock.hours;
    if diff > 12.0 {
        diff -= 24.0;
    } else if diff < -12.0 {
        diff += 24.0;
    }
    clock.hours = (clock.hours + diff * (1.0 - (-4.0 * time.delta_secs()).exp())).rem_euclid(24.0);

    // Le soleil se lève à l'est (+x), culmine au sud (-z... ici +y du monde)
    // et se couche à l'ouest.
    let angle = (clock.hours - 6.0) / 24.0 * TAU;
    let tilt: f32 = 0.55; // inclinaison de la course du soleil
    let sun_dir = Vec3::new(
        angle.cos(),
        angle.sin() * tilt.cos(),
        angle.sin() * tilt.sin(),
    )
    .normalize();
    let elevation = sun_dir.y;
    let day = smooth(-0.12, 0.25, elevation);

    if let Ok((mut light, mut t)) = sun.single_mut() {
        *t = Transform::IDENTITY.looking_to(-sun_dir, Vec3::Y);
        light.illuminance = lux::RAW_SUNLIGHT * smooth(-0.03, 0.08, elevation);
        light.shadow_maps_enabled = elevation > 0.0;
    }
    let moon_dir = Vec3::new(
        -sun_dir.x,
        (-sun_dir.y).max(-0.2) + 0.15,
        -sun_dir.z * 0.6 + 0.3,
    )
    .normalize();
    if let Ok((mut light, mut t)) = moon.single_mut() {
        *t = Transform::IDENTITY.looking_to(-moon_dir, Vec3::Y);
        light.illuminance = 25.0 * (1.0 - day) * smooth(-0.05, 0.2, moon_dir.y);
    }
    // Exposition : grand jour vers 15 EV, nuit vers 6 EV.
    let ev = 4.5 + 10.0 * smooth(-0.16, 0.35, elevation);
    for (mut exposure, fog) in &mut cams {
        exposure.ev100 = ev;
        if let Some(mut fog) = fog {
            let night = Color::srgb(0.02, 0.03, 0.06);
            let haze = Color::srgb(0.62, 0.72, 0.85);
            let dusk = Color::srgb(0.85, 0.60, 0.45);
            let c = mix(night, mix(dusk, haze, smooth(0.05, 0.35, elevation)), day);
            fog.color = c;
            fog.directional_light_color = mix(Color::NONE, Color::srgba(1.0, 0.85, 0.6, 0.5), day);
        }
    }
    if let Ok((mut vis, mut t)) = stars.single_mut() {
        *vis = if elevation < -0.05 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        t.rotation = Quat::from_rotation_x(angle * 0.2) * Quat::from_rotation_y(angle);
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let (a, b) = (a.to_linear(), b.to_linear());
    Color::LinearRgba(LinearRgba::new(
        a.red + (b.red - a.red) * t,
        a.green + (b.green - a.green) * t,
        a.blue + (b.blue - a.blue) * t,
        a.alpha + (b.alpha - a.alpha) * t,
    ))
}

fn animate_water(
    time: Res<Time>,
    water: Query<&MeshMaterial3d<StandardMaterial>, With<Water>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let t = time.elapsed_secs();
    for m in &water {
        if let Some(mut mat) = materials.get_mut(&m.0) {
            let scale = WATER_SIZE / 24.0;
            mat.uv_transform = Affine2::from_scale_angle_translation(
                Vec2::splat(scale),
                0.0,
                Vec2::new(t * 0.010, t * 0.006),
            );
        }
    }
}

fn rebuild_terrain(
    mut dirty: ResMut<TerrainDirty>,
    map: Res<TerrainMap>,
    terrain: Query<&Mesh3d, With<RegionTerrain>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut statics: Query<(&GroundedStatic, &mut Transform)>,
) {
    if !dirty.0 {
        return;
    }
    dirty.0 = false;
    for m in &terrain {
        if let Some(mut mesh) = meshes.get_mut(&m.0) {
            *mesh = region_mesh(&map.0);
        }
    }
    for (g, mut t) in &mut statics {
        t.translation.y = map.height_at(t.translation.x, t.translation.z) + g.offset;
    }
}

fn toggle_borders(
    keys: Res<ButtonInput<KeyCode>>,
    game: Res<Game>,
    mut q: Query<&mut Visibility, With<ParcelBorder>>,
) {
    if game.chat.is_some() || !keys.just_pressed(KeyCode::KeyP) {
        return;
    }
    for mut v in &mut q {
        *v = match *v {
            Visibility::Hidden => Visibility::Inherited,
            _ => Visibility::Hidden,
        };
    }
}

fn snap_grounded(map: Res<TerrainMap>, mut q: Query<&mut Transform, With<Grounded>>) {
    for mut t in &mut q {
        t.translation.y = map.height_at(t.translation.x, t.translation.z);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allees_aux_limites_de_parcelle() {
        assert!(distance_to_path(PARCEL_SIZE, 30.0) < 0.01);
        assert!(
            (distance_to_path(PARCEL_SIZE / 2.0, PARCEL_SIZE / 2.0) - PARCEL_SIZE / 2.0).abs()
                < 0.01
        );
    }
}
