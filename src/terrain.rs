//! Relief du monde : carte des hauteurs (heightmap) partagée par le serveur
//! et le client.
//!
//! La région de 512 m est décrite par une grille de 257 × 257 hauteurs, une
//! tous les 2 m. Le relief de départ est calculé (bruit déterministe), puis
//! peut être modifié par le terraformage, parcelle par parcelle.
//!
//! Hors de la région, [`base_height`] donne le paysage lointain (collines,
//! forêts, mer, montagnes) que le client affiche pour l'horizon.
//!
//! Repère : x et y sont les coordonnées horizontales du monde (y du monde =
//! z de Bevy), la hauteur est en mètres au-dessus du niveau de la mer.

use serde::{Deserialize, Serialize};

use crate::cadastre::WORLD_SIZE;

/// Nombre de hauteurs par côté de la région.
pub const TERRAIN_RES: usize = 257;
/// Distance entre deux hauteurs voisines, en mètres.
pub const TERRAIN_STEP: f32 = WORLD_SIZE / (TERRAIN_RES - 1) as f32;
/// Niveau de l'eau (mer et lacs).
pub const WATER_LEVEL: f32 = 0.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Heightmap {
    /// Hauteurs ligne par ligne : index = iy * TERRAIN_RES + ix.
    pub heights: Vec<f32>,
}

impl Default for Heightmap {
    fn default() -> Self {
        Self::generate()
    }
}

impl Heightmap {
    /// Relief de départ de la région, toujours le même.
    pub fn generate() -> Self {
        let mut heights = Vec::with_capacity(TERRAIN_RES * TERRAIN_RES);
        for iy in 0..TERRAIN_RES {
            for ix in 0..TERRAIN_RES {
                heights.push(base_height(
                    ix as f32 * TERRAIN_STEP,
                    iy as f32 * TERRAIN_STEP,
                ));
            }
        }
        Self { heights }
    }

    pub fn get(&self, ix: usize, iy: usize) -> f32 {
        self.heights[iy.min(TERRAIN_RES - 1) * TERRAIN_RES + ix.min(TERRAIN_RES - 1)]
    }

    pub fn set(&mut self, ix: usize, iy: usize, h: f32) {
        if ix < TERRAIN_RES && iy < TERRAIN_RES {
            self.heights[iy * TERRAIN_RES + ix] = h;
        }
    }

    /// Hauteur du sol en (x, y), interpolée entre les points de la grille.
    /// Hors de la région, on prend le bord le plus proche.
    pub fn height_at(&self, x: f32, y: f32) -> f32 {
        let max = (TERRAIN_RES - 1) as f32;
        let fx = (x / TERRAIN_STEP).clamp(0.0, max);
        let fy = (y / TERRAIN_STEP).clamp(0.0, max);
        let (ix, iy) = (fx.floor() as usize, fy.floor() as usize);
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let h00 = self.get(ix, iy);
        let h10 = self.get(ix + 1, iy);
        let h01 = self.get(ix, iy + 1);
        let h11 = self.get(ix + 1, iy + 1);
        let a = h00 + (h10 - h00) * tx;
        let b = h01 + (h11 - h01) * tx;
        a + (b - a) * ty
    }

    /// Normale du sol (x, hauteur, y), normalisée.
    pub fn normal_at(&self, x: f32, y: f32) -> [f32; 3] {
        let e = TERRAIN_STEP;
        let dx = self.height_at(x + e, y) - self.height_at(x - e, y);
        let dy = self.height_at(x, y + e) - self.height_at(x, y - e);
        normalize([-dx, 2.0 * e, -dy])
    }
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

/// Distance (en mètres) d'un point au carré de la région, 0 à l'intérieur.
pub fn distance_outside(x: f32, y: f32) -> f32 {
    let dx = (-x).max(x - WORLD_SIZE).max(0.0);
    let dy = (-y).max(y - WORLD_SIZE).max(0.0);
    (dx * dx + dy * dy).sqrt()
}

/// Relief « naturel » en tout point, dans la région comme au-delà.
///
/// Dans la région : collines douces entre 1 et 13 m environ, pour pouvoir construire
/// partout. Autour : une campagne vallonnée, puis de vraies collines au nord
/// et à l'ouest, une côte et la mer au sud-est.
pub fn base_height(x: f32, y: f32) -> f32 {
    let inner = 6.5 + fbm(x / 150.0, y / 150.0, 4, 11) * 6.5;
    let d = distance_outside(x, y);
    if d <= 0.0 {
        return inner;
    }
    // Direction depuis le centre : la mer est au sud-est (x et y grands).
    let c = WORLD_SIZE / 2.0;
    let (dx, dy) = (x - c, y - c);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let toward_sea = ((dx + dy) / (len * std::f32::consts::SQRT_2)).clamp(-1.0, 1.0);
    let coast = smoothstep(
        -0.1,
        0.6,
        toward_sea + fbm(x / 300.0, y / 300.0, 2, 5) * 0.4,
    );

    let hills = (fbm(x / 260.0, y / 260.0, 5, 23) * 0.5 + 0.5).powf(1.6) * 70.0;
    let ridges = ridged(x / 600.0, y / 600.0, 4, 37) * 160.0;
    let far = smoothstep(150.0, 900.0, d);
    let land = inner + hills * smoothstep(20.0, 300.0, d) + ridges * far;
    let sea = WATER_LEVEL - 4.0 - 25.0 * smoothstep(40.0, 500.0, d);
    // Plage : la terre descend doucement vers la mer.
    let shore = smoothstep(30.0, 160.0, d) * coast;
    land + (sea - land) * shore
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash(ix: i32, iy: i32, seed: u32) -> f32 {
    let mut h = (ix as u32).wrapping_mul(0x8da6_b343)
        ^ (iy as u32).wrapping_mul(0xd816_3841)
        ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0x00ff_ffff) as f32 / 0x0080_0000 as f32 - 1.0
}

/// Bruit de valeur lissé, entre -1 et 1.
pub fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (tx, ty) = (x - x0, y - y0);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let (ix, iy) = (x0 as i32, y0 as i32);
    let a = hash(ix, iy, seed);
    let b = hash(ix + 1, iy, seed);
    let c = hash(ix, iy + 1, seed);
    let d = hash(ix + 1, iy + 1, seed);
    let ab = a + (b - a) * sx;
    let cd = c + (d - c) * sx;
    ab + (cd - ab) * sy
}

/// Somme de plusieurs octaves de bruit, à peu près entre -1 et 1.
pub fn fbm(x: f32, y: f32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        sum += value_noise(x * freq, y * freq, seed + o * 101) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.03;
    }
    sum / norm
}

/// Bruit « en crêtes », entre 0 et 1, pour des montagnes.
fn ridged(x: f32, y: f32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        let n = 1.0 - value_noise(x * freq, y * freq, seed + o * 57).abs();
        sum += n * n * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.1;
    }
    sum / norm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_constructible_et_hors_de_l_eau() {
        let map = Heightmap::generate();
        for &h in &map.heights {
            assert!(h > WATER_LEVEL + 0.5 && h < 14.0, "hauteur {h}");
        }
    }

    #[test]
    fn interpolation_aux_points_de_grille() {
        let mut map = Heightmap::generate();
        map.set(10, 20, 42.0);
        assert_eq!(
            map.height_at(10.0 * TERRAIN_STEP, 20.0 * TERRAIN_STEP),
            42.0
        );
        assert_eq!(map.get(10, 20), 42.0);
    }

    #[test]
    fn raccord_avec_le_paysage_exterieur() {
        let map = Heightmap::generate();
        for i in 0..TERRAIN_RES {
            let t = i as f32 * TERRAIN_STEP;
            assert!((map.get(i, 0) - base_height(t, 0.0)).abs() < 1e-4);
            assert!((base_height(t, -0.01) - base_height(t, 0.0)).abs() < 0.01);
        }
    }

    #[test]
    fn il_y_a_la_mer_au_loin() {
        assert!(base_height(1400.0, 1400.0) < WATER_LEVEL);
    }
}
