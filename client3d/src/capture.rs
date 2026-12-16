//! Capture d'écran automatique, pour vérifier le rendu sans jouer.
//!
//! TERRAVA_CAPTURE=fichier.png : enregistre une image après quelques
//! secondes puis quitte. TERRAVA_HOUR=18.5 fixe l'heure du ciel.
//! TERRAVA_CAMERA="x,y,z,cx,cy,cz" place la caméra (position, cible).

use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, save_to_disk},
};

use crate::scenery::SkyClock;

pub struct CapturePlugin;

impl Plugin for CapturePlugin {
    fn build(&self, app: &mut App) {
        if let Some(h) = std::env::var("TERRAVA_HOUR")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            app.add_systems(Update, move |mut c: ResMut<SkyClock>| c.forced = Some(h));
        }
        if let Some(path) = std::env::var("TERRAVA_CAPTURE").ok() {
            app.add_systems(
                Update,
                move |mut commands: Commands,
                      time: Res<Time>,
                      mut done: Local<u8>,
                      mut exit: MessageWriter<AppExit>| {
                    let t = time.elapsed_secs();
                    if *done == 0 && t > 12.0 {
                        commands
                            .spawn(Screenshot::primary_window())
                            .observe(save_to_disk(path.clone()));
                        *done = 1;
                    } else if *done == 1 && t > 16.0 {
                        exit.write(AppExit::Success);
                    }
                },
            );
        }
        let cam: Option<Vec<f32>> = std::env::var("TERRAVA_CAMERA")
            .ok()
            .map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect());
        if let Some(c) = cam.filter(|c| c.len() == 6) {
            app.add_systems(
                PostUpdate,
                (move |mut q: Query<&mut Transform, With<Camera3d>>| {
                    for mut t in &mut q {
                        *t = Transform::from_xyz(c[0], c[1], c[2])
                            .looking_at(Vec3::new(c[3], c[4], c[5]), Vec3::Y);
                    }
                })
                .before(bevy::transform::TransformSystems::Propagate),
            );
        }
    }
}
