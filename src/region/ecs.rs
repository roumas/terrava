//! Monde ECS d'une région : avatars, positions, et suivi des parcelles.

use bevy_ecs::prelude::*;

use crate::{cadastre, protocol::Appearance};

#[derive(Component, Debug)]
pub struct Avatar {
    pub conn_id: u64,
    pub account_id: i64,
    pub name: String,
}

#[derive(Component, Debug, Clone, Copy)]
pub struct Position {
    pub x: f32,
    pub y: f32,
}

#[derive(Component, Debug, Clone, Copy, Default)]
pub struct Velocity {
    pub x: f32,
    pub y: f32,
}

/// Parcelle sur laquelle se trouve l'avatar (0 = pas encore calculée).
#[derive(Component, Debug, Default)]
pub struct CurrentParcel(pub i64);

/// Apparence choisie par le joueur.
#[derive(Component, Debug, Clone, Default)]
pub struct Look(pub Appearance);

#[derive(Resource)]
pub struct TickDt(pub f32);

/// Changements de parcelle détectés pendant le tick : (connexion, parcelle).
#[derive(Resource, Default)]
pub struct ParcelChanges(pub Vec<(u64, i64)>);

pub const MAX_SPEED: f32 = 10.0;

pub fn movement(dt: Res<TickDt>, mut q: Query<(&mut Position, &Velocity)>) {
    for (mut pos, vel) in &mut q {
        pos.x = (pos.x + vel.x * dt.0).clamp(0.0, cadastre::WORLD_SIZE - 0.01);
        pos.y = (pos.y + vel.y * dt.0).clamp(0.0, cadastre::WORLD_SIZE - 0.01);
    }
}

pub fn track_parcels(
    mut changes: ResMut<ParcelChanges>,
    mut q: Query<(&Avatar, &Position, &mut CurrentParcel)>,
) {
    for (avatar, pos, mut current) in &mut q {
        let parcel = cadastre::parcel_at(pos.x, pos.y);
        if parcel != current.0 {
            current.0 = parcel;
            changes.0.push((avatar.conn_id, parcel));
        }
    }
}

pub fn new_world(dt: f32) -> (World, Schedule) {
    let mut world = World::new();
    world.insert_resource(TickDt(dt));
    world.insert_resource(ParcelChanges::default());
    let mut schedule = Schedule::default();
    schedule.add_systems((movement, track_parcels).chain());
    (world, schedule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_avatar_qui_marche_change_de_parcelle() {
        let (mut world, mut schedule) = new_world(1.0);
        world.spawn((
            Avatar {
                conn_id: 7,
                account_id: 1,
                name: "A".into(),
            },
            Position { x: 50.0, y: 10.0 },
            Velocity { x: 10.0, y: 0.0 },
            CurrentParcel::default(),
        ));
        schedule.run(&mut world);
        // Premier tick : x = 60, parcelle 1 détectée.
        assert_eq!(world.resource::<ParcelChanges>().0, vec![(7, 1)]);
        world.resource_mut::<ParcelChanges>().0.clear();
        schedule.run(&mut world); // x = 70 → parcelle 2
        assert_eq!(world.resource::<ParcelChanges>().0, vec![(7, 2)]);
    }
}
