//! Avatars humanoïdes : un corps articulé (tête, cheveux, bras, jambes)
//! construit à partir de formes simples, avec une animation de marche.
//!
//! Utilisation : mettre un composant [`AvatarLook`] sur l'entité de
//! l'avatar (celle qui se déplace, pieds au sol, regard vers -Z). Le corps
//! est créé comme enfant, et reconstruit chaque fois que `AvatarLook`
//! change (création d'avatar, réception de l'apparence d'un autre joueur).

use std::{collections::HashMap, f32::consts::FRAC_PI_2};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Apparence d'un avatar. Couleurs en sRGB (0..1).
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AvatarLook {
    pub skin: [f32; 3],
    pub hair: [f32; 3],
    pub shirt: [f32; 3],
    pub pants: [f32; 3],
    /// Taille en mètres (1.5 à 2.1).
    pub height: f32,
    /// Carrure : 0.8 (mince) à 1.3 (costaud).
    pub build: f32,
    /// 0 courts, 1 longs, 2 chauve, 3 chignon.
    pub hair_style: u8,
}

impl Default for AvatarLook {
    fn default() -> Self {
        Self::from_seed(0)
    }
}

impl AvatarLook {
    /// Apparence variée mais stable à partir d'un nombre (l'id du compte).
    pub fn from_seed(seed: i64) -> Self {
        let mut s = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5851_f42d;
        let mut next = move |n: usize| {
            s ^= s >> 29;
            s = s.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            s ^= s >> 32;
            (s % n as u64) as usize
        };
        const SKINS: [[f32; 3]; 6] = [
            [0.96, 0.80, 0.69],
            [0.91, 0.72, 0.58],
            [0.80, 0.60, 0.45],
            [0.65, 0.45, 0.32],
            [0.48, 0.32, 0.22],
            [0.35, 0.23, 0.16],
        ];
        const HAIRS: [[f32; 3]; 6] = [
            [0.10, 0.07, 0.05],
            [0.30, 0.18, 0.10],
            [0.55, 0.35, 0.18],
            [0.85, 0.70, 0.40],
            [0.60, 0.25, 0.12],
            [0.75, 0.75, 0.75],
        ];
        const SHIRTS: [[f32; 3]; 8] = [
            [0.80, 0.25, 0.20],
            [0.20, 0.40, 0.75],
            [0.95, 0.95, 0.92],
            [0.25, 0.55, 0.35],
            [0.95, 0.70, 0.20],
            [0.45, 0.30, 0.60],
            [0.15, 0.15, 0.17],
            [0.85, 0.50, 0.60],
        ];
        const PANTS: [[f32; 3]; 5] = [
            [0.15, 0.20, 0.35],
            [0.12, 0.12, 0.13],
            [0.45, 0.38, 0.28],
            [0.30, 0.32, 0.30],
            [0.55, 0.50, 0.42],
        ];
        Self {
            skin: SKINS[next(SKINS.len())],
            hair: HAIRS[next(HAIRS.len())],
            shirt: SHIRTS[next(SHIRTS.len())],
            pants: PANTS[next(PANTS.len())],
            height: 1.65 + next(30) as f32 / 100.0,
            build: 0.9 + next(25) as f32 / 100.0,
            hair_style: next(4) as u8,
        }
    }
}

/// Corps actuellement attaché à un avatar.
#[derive(Component)]
struct Body(Entity);

/// Racine du corps : état de l'animation.
#[derive(Component)]
struct Humanoid {
    phase: f32,
    speed: f32,
    last: Option<Vec3>,
}

#[derive(Clone, Copy, PartialEq)]
enum Joint {
    Pelvis,
    Shoulder,
    Elbow,
    Hip,
    Knee,
}

/// Articulation animée : `owner` est la racine du corps, `side` vaut ±1.
#[derive(Component)]
struct Limb {
    owner: Entity,
    joint: Joint,
    side: f32,
    rest: Vec3,
}

#[derive(Resource)]
struct BodyMeshes {
    capsule: Handle<Mesh>,
    sphere: Handle<Mesh>,
    cube: Handle<Mesh>,
}

pub struct HumanoidPlugin;

impl Plugin for HumanoidPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, init_meshes)
            .add_systems(PostUpdate, build_bodies)
            .add_systems(Update, animate);
    }
}

fn init_meshes(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.insert_resource(BodyMeshes {
        // Capsule de rayon 0.5 et de hauteur totale 2 : on l'étire ensuite.
        capsule: meshes.add(
            Capsule3d::new(0.5, 1.0)
                .mesh()
                .rings(4)
                .latitudes(12)
                .longitudes(16),
        ),
        sphere: meshes.add(Sphere::new(0.5).mesh().uv(20, 14)),
        cube: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
    });
}

fn skin_material(c: [f32; 3], roughness: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(c[0], c[1], c[2]),
        perceptual_roughness: roughness,
        reflectance: 0.35,
        ..default()
    }
}

fn build_bodies(
    mut commands: Commands,
    meshes: Option<Res<BodyMeshes>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    looks: Query<(Entity, &AvatarLook, Option<&Body>), Changed<AvatarLook>>,
) {
    let Some(meshes) = meshes else {
        return;
    };
    for (avatar, look, old) in &looks {
        if let Some(Body(old)) = old {
            commands.entity(*old).despawn();
        }
        let skin = materials.add(skin_material(look.skin, 0.6));
        let hair = materials.add(skin_material(look.hair, 0.75));
        let shirt = materials.add(skin_material(look.shirt, 0.85));
        let pants = materials.add(skin_material(look.pants, 0.9));
        let shoes = materials.add(skin_material([0.10, 0.08, 0.07], 0.5));
        let eyes = materials.add(skin_material([0.05, 0.05, 0.06], 0.2));
        let b = look.build.clamp(0.7, 1.4);

        let root = commands
            .spawn((
                Transform::from_scale(Vec3::splat(look.height.clamp(1.3, 2.3) / 1.8)),
                Visibility::default(),
                Humanoid {
                    phase: 0.0,
                    speed: 0.0,
                    last: None,
                },
                ChildOf(avatar),
            ))
            .id();
        commands.entity(avatar).insert(Body(root));

        // Une pièce du corps : capsule/sphère/cube étirés.
        let part = |mesh: &Handle<Mesh>, mat: &Handle<StandardMaterial>, t: Transform| {
            (Mesh3d(mesh.clone()), MeshMaterial3d(mat.clone()), t)
        };
        // Capsule verticale de rayon r et de longueur totale l, centrée en c.
        let limb = |r: f32, l: f32, c: Vec3| {
            Transform::from_translation(c).with_scale(Vec3::new(r * 2.0, l / 2.0, r * 2.0))
        };
        let joint = |j: Joint, side: f32, at: Vec3| {
            (
                Transform::from_translation(at),
                Visibility::default(),
                Limb {
                    owner: root,
                    joint: j,
                    side,
                    rest: at,
                },
            )
        };

        commands.entity(root).with_children(|r| {
            // Bassin (tout le haut du corps en dépend, pour le balancement).
            r.spawn(joint(Joint::Pelvis, 0.0, Vec3::new(0.0, 0.95, 0.0)))
                .with_children(|p| {
                    p.spawn(part(
                        &meshes.capsule,
                        &pants,
                        Transform::from_xyz(0.0, 0.02, 0.0)
                            .with_rotation(Quat::from_rotation_z(FRAC_PI_2))
                            .with_scale(Vec3::new(0.30 * b, 0.17 * b, 0.22)),
                    ));
                    // Torse, un peu aplati d'avant en arrière.
                    p.spawn(part(
                        &meshes.capsule,
                        &shirt,
                        Transform::from_xyz(0.0, 0.30, 0.0).with_scale(Vec3::new(
                            0.36 * b,
                            0.30,
                            0.24 * b,
                        )),
                    ));
                    // Épaules.
                    p.spawn(part(
                        &meshes.capsule,
                        &shirt,
                        Transform::from_xyz(0.0, 0.47, 0.0)
                            .with_rotation(Quat::from_rotation_z(FRAC_PI_2))
                            .with_scale(Vec3::new(0.15, 0.25 * b, 0.15)),
                    ));
                    // Cou et tête.
                    p.spawn(part(
                        &meshes.capsule,
                        &skin,
                        limb(0.05, 0.16, Vec3::new(0.0, 0.58, 0.0)),
                    ));
                    p.spawn(part(
                        &meshes.sphere,
                        &skin,
                        Transform::from_xyz(0.0, 0.73, 0.0).with_scale(Vec3::new(0.21, 0.25, 0.23)),
                    ));
                    p.spawn(part(
                        &meshes.sphere,
                        &skin,
                        Transform::from_xyz(0.0, 0.72, -0.115)
                            .with_scale(Vec3::new(0.035, 0.05, 0.05)),
                    ));
                    for side in [-1.0, 1.0] {
                        p.spawn(part(
                            &meshes.sphere,
                            &eyes,
                            Transform::from_xyz(0.042 * side, 0.75, -0.098)
                                .with_scale(Vec3::splat(0.028)),
                        ));
                        // Oreilles.
                        p.spawn(part(
                            &meshes.sphere,
                            &skin,
                            Transform::from_xyz(0.105 * side, 0.73, 0.0)
                                .with_scale(Vec3::new(0.03, 0.06, 0.045)),
                        ));
                    }
                    // Cheveux.
                    if look.hair_style != 2 {
                        p.spawn(part(
                            &meshes.sphere,
                            &hair,
                            Transform::from_xyz(0.0, 0.77, 0.018)
                                .with_scale(Vec3::new(0.225, 0.22, 0.235)),
                        ));
                    }
                    match look.hair_style {
                        1 => {
                            p.spawn(part(
                                &meshes.capsule,
                                &hair,
                                Transform::from_xyz(0.0, 0.62, 0.07)
                                    .with_scale(Vec3::new(0.21, 0.13, 0.10)),
                            ));
                        }
                        3 => {
                            p.spawn(part(
                                &meshes.sphere,
                                &hair,
                                Transform::from_xyz(0.0, 0.84, 0.09).with_scale(Vec3::splat(0.11)),
                            ));
                        }
                        _ => {}
                    }

                    // Bras.
                    for side in [-1.0, 1.0] {
                        p.spawn(joint(
                            Joint::Shoulder,
                            side,
                            Vec3::new(0.205 * b * side, 0.47, 0.0),
                        ))
                        .with_children(|s| {
                            s.spawn(part(
                                &meshes.capsule,
                                &shirt,
                                limb(0.055, 0.32, Vec3::new(0.0, -0.13, 0.0)),
                            ));
                            s.spawn(joint(Joint::Elbow, side, Vec3::new(0.0, -0.28, 0.0)))
                                .with_children(|e| {
                                    e.spawn(part(
                                        &meshes.capsule,
                                        &skin,
                                        limb(0.045, 0.28, Vec3::new(0.0, -0.12, 0.0)),
                                    ));
                                    e.spawn(part(
                                        &meshes.sphere,
                                        &skin,
                                        Transform::from_xyz(0.0, -0.28, -0.005)
                                            .with_scale(Vec3::new(0.07, 0.10, 0.05)),
                                    ));
                                });
                        });
                    }
                });

            // Jambes (attachées au bassin par la racine, pour garder les
            // pieds au sol pendant le balancement).
            for side in [-1.0, 1.0] {
                r.spawn(joint(
                    Joint::Hip,
                    side,
                    Vec3::new(0.095 * b * side, 0.92, 0.0),
                ))
                .with_children(|h| {
                    h.spawn(part(
                        &meshes.capsule,
                        &pants,
                        limb(0.08 * b.sqrt(), 0.46, Vec3::new(0.0, -0.20, 0.0)),
                    ));
                    h.spawn(joint(Joint::Knee, side, Vec3::new(0.0, -0.43, 0.0)))
                        .with_children(|k| {
                            k.spawn(part(
                                &meshes.capsule,
                                &pants,
                                limb(0.062, 0.44, Vec3::new(0.0, -0.20, 0.0)),
                            ));
                            k.spawn(part(
                                &meshes.cube,
                                &shoes,
                                Transform::from_xyz(0.0, -0.44, -0.05)
                                    .with_scale(Vec3::new(0.11, 0.08, 0.26)),
                            ));
                        });
                });
            }
        });
    }
}

fn animate(
    time: Res<Time>,
    mut bodies: Query<(Entity, &mut Humanoid, &GlobalTransform)>,
    mut limbs: Query<(&Limb, &mut Transform)>,
) {
    let dt = time.delta_secs().max(1e-4);
    let mut state: HashMap<Entity, (f32, f32)> = HashMap::new();
    for (e, mut h, gt) in &mut bodies {
        let pos = gt.translation();
        let moved = h
            .last
            .map(|l| Vec2::new(pos.x - l.x, pos.z - l.z).length())
            .unwrap_or(0.0);
        h.last = Some(pos);
        let speed = (moved / dt).min(15.0);
        h.speed += (speed - h.speed) * (1.0 - (-10.0 * dt).exp());
        // Une foulée de ~1,5 m (plus longue en courant).
        let stride = 1.3 + h.speed * 0.08;
        h.phase = (h.phase + h.speed * dt / stride * std::f32::consts::TAU) % std::f32::consts::TAU;
        if h.speed < 0.2 {
            // À l'arrêt, on revient doucement en position neutre.
            h.phase *= 1.0 - (1.0 - (-6.0 * dt).exp());
        }
        state.insert(e, (h.phase, (h.speed / 5.0).clamp(0.0, 1.6)));
    }
    let t = time.elapsed_secs();
    for (limb, mut tr) in &mut limbs {
        let Some(&(phase, amp)) = state.get(&limb.owner) else {
            continue;
        };
        let s = (phase
            + if limb.side > 0.0 {
                0.0
            } else {
                std::f32::consts::PI
            })
        .sin();
        let c = (phase
            + if limb.side > 0.0 {
                0.0
            } else {
                std::f32::consts::PI
            })
        .cos();
        let breath = (t * 1.6).sin() * 0.01 * (1.0 - amp.min(1.0));
        match limb.joint {
            Joint::Pelvis => {
                // Petit rebond à chaque pas et respiration à l'arrêt.
                let bob = (phase * 2.0).cos().abs() * 0.035 * amp.min(1.0);
                tr.translation = limb.rest + Vec3::Y * (bob + breath);
                tr.rotation = Quat::from_rotation_y(phase.sin() * 0.08 * amp)
                    * Quat::from_rotation_x(-0.06 * (amp - 1.0).max(0.0));
            }
            Joint::Hip => tr.rotation = Quat::from_rotation_x(s * 0.55 * amp),
            Joint::Knee => tr.rotation = Quat::from_rotation_x(-(c.max(0.0) * 0.9 + 0.05) * amp),
            Joint::Shoulder => {
                tr.rotation = Quat::from_rotation_x(-s * 0.5 * amp)
                    * Quat::from_rotation_z(limb.side * (0.06 + breath));
            }
            Joint::Elbow => {
                tr.rotation =
                    Quat::from_rotation_x(0.15 + 0.5 * amp.min(1.2) + (s * 0.2 * amp).max(0.0))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apparence_stable_et_variee() {
        assert_eq!(AvatarLook::from_seed(7), AvatarLook::from_seed(7));
        let distinct = (0..20)
            .map(|i| format!("{:?}", AvatarLook::from_seed(i).shirt))
            .collect::<std::collections::HashSet<_>>();
        assert!(distinct.len() > 3);
    }
}
