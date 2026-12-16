//! Terraformage des parcelles.
//!
//! Le relief du monde est une grille de hauteurs, un point tous les
//! `STEP` mètres. Chaque parcelle en couvre un carré de `PATCH_RES` ×
//! `PATCH_RES` points (bords compris, partagés avec les voisines). Le serveur
//! ne stocke que les parcelles modifiées, sous forme de « patch ».
//!
//! Règle de propriété : un joueur ne modifie que les points **strictement
//! intérieurs** à sa parcelle. Les bords, partagés avec les voisins, ne
//! bougent jamais : on ne peut pas creuser chez les autres.

use crate::{
    cadastre::{self, PARCEL_SIZE},
    protocol::TerraformTool,
};

/// Nombre de cases par côté de parcelle.
pub const CELLS: usize = 32;
/// Points par côté d'un patch (bords compris).
pub const PATCH_RES: usize = CELLS + 1;
/// Distance entre deux points de la grille, en mètres.
pub const STEP: f32 = PARCEL_SIZE / CELLS as f32;
pub const MIN_HEIGHT: f32 = -20.0;
pub const MAX_HEIGHT: f32 = 60.0;
pub const MIN_RADIUS: f32 = 1.0;
pub const MAX_RADIUS: f32 = 16.0;
/// Hauteur ajoutée/retirée au centre du pinceau à chaque coup (mètres).
pub const BRUSH_STRENGTH: f32 = 0.35;

/// Coin (x, y) du monde où commence la parcelle.
pub fn patch_origin(parcel_id: i64) -> (f32, f32) {
    let (gx, gy) = cadastre::grid_coords(parcel_id);
    (gx as f32 * PARCEL_SIZE, gy as f32 * PARCEL_SIZE)
}

/// Indices globaux (ix, iy) du premier point de la parcelle dans la grille
/// du monde (`(GRID * CELLS + 1)` points par côté).
pub fn patch_grid_origin(parcel_id: i64) -> (usize, usize) {
    let (gx, gy) = cadastre::grid_coords(parcel_id);
    (gx as usize * CELLS, gy as usize * CELLS)
}

/// Patch plat (hauteur 0 partout).
pub fn flat_patch() -> Vec<f32> {
    vec![0.0; PATCH_RES * PATCH_RES]
}

/// Relief d'origine d'une parcelle, avant toute modification par un joueur.
pub fn base_patch(_parcel_id: i64) -> Vec<f32> {
    flat_patch()
}

fn idx(i: usize, j: usize) -> usize {
    j * PATCH_RES + i
}

/// Hauteur interpolée dans un patch, (x, y) en coordonnées du monde.
pub fn patch_height_at(heights: &[f32], parcel_id: i64, x: f32, y: f32) -> f32 {
    let (ox, oy) = patch_origin(parcel_id);
    let fx = ((x - ox) / STEP).clamp(0.0, CELLS as f32);
    let fy = ((y - oy) / STEP).clamp(0.0, CELLS as f32);
    let (i, j) = ((fx as usize).min(CELLS - 1), (fy as usize).min(CELLS - 1));
    let (tx, ty) = (fx - i as f32, fy - j as f32);
    let h = |a, b| heights[idx(a, b)];
    let top = h(i, j) * (1.0 - tx) + h(i + 1, j) * tx;
    let bottom = h(i, j + 1) * (1.0 - tx) + h(i + 1, j + 1) * tx;
    top * (1.0 - ty) + bottom * ty
}

/// Applique un coup de pinceau sur le patch d'une parcelle. Retourne `true`
/// si au moins un point a changé.
pub fn apply_brush(
    heights: &mut [f32],
    parcel_id: i64,
    tool: TerraformTool,
    x: f32,
    y: f32,
    radius: f32,
) -> bool {
    assert_eq!(heights.len(), PATCH_RES * PATCH_RES);
    if !x.is_finite() || !y.is_finite() || !radius.is_finite() {
        return false;
    }
    let radius = radius.clamp(MIN_RADIUS, MAX_RADIUS);
    let (ox, oy) = patch_origin(parcel_id);
    let target = patch_height_at(heights, parcel_id, x, y);
    let before = heights.to_vec();
    let mut changed = false;
    // Points strictement intérieurs seulement.
    for j in 1..CELLS {
        for i in 1..CELLS {
            let px = ox + i as f32 * STEP;
            let py = oy + j as f32 * STEP;
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            if d >= radius {
                continue;
            }
            // Atténuation douce : 1 au centre, 0 au bord du pinceau.
            let t = 1.0 - d / radius;
            let falloff = t * t * (3.0 - 2.0 * t);
            let h = before[idx(i, j)];
            let new = match tool {
                TerraformTool::Raise => h + BRUSH_STRENGTH * falloff,
                TerraformTool::Lower => h - BRUSH_STRENGTH * falloff,
                TerraformTool::Flatten => h + (target - h) * 0.5 * falloff,
                TerraformTool::Smooth => {
                    let avg = (before[idx(i - 1, j)]
                        + before[idx(i + 1, j)]
                        + before[idx(i, j - 1)]
                        + before[idx(i, j + 1)])
                        / 4.0;
                    h + (avg - h) * 0.6 * falloff
                }
            }
            .clamp(MIN_HEIGHT, MAX_HEIGHT);
            if (new - h).abs() > 1e-5 {
                heights[idx(i, j)] = new;
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elever_puis_lisser() {
        let id = cadastre::parcel_id(2, 3);
        let mut h = flat_patch();
        let (ox, oy) = patch_origin(id);
        let (cx, cy) = (ox + 32.0, oy + 32.0);
        assert!(apply_brush(&mut h, id, TerraformTool::Raise, cx, cy, 6.0));
        let peak = patch_height_at(&h, id, cx, cy);
        assert!((peak - BRUSH_STRENGTH).abs() < 1e-4);
        assert!(apply_brush(&mut h, id, TerraformTool::Smooth, cx, cy, 6.0));
        assert!(patch_height_at(&h, id, cx, cy) < peak);
        assert!(apply_brush(&mut h, id, TerraformTool::Lower, cx, cy, 6.0));
    }

    #[test]
    fn les_bords_ne_bougent_jamais() {
        let id = cadastre::parcel_id(0, 0);
        let mut h = flat_patch();
        // Pinceau énorme posé sur le coin : seul l'intérieur change.
        for _ in 0..50 {
            apply_brush(&mut h, id, TerraformTool::Raise, 1.0, 1.0, MAX_RADIUS);
        }
        for k in 0..PATCH_RES {
            for (i, j) in [(k, 0), (k, CELLS), (0, k), (CELLS, k)] {
                assert_eq!(h[idx(i, j)], 0.0);
            }
        }
        assert!(h[idx(1, 1)] > 1.0);
        assert!(h.iter().all(|v| *v <= MAX_HEIGHT));
    }
}
