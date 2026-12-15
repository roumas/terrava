//! Cadastre : découpage du monde en une grille de parcelles.
//!
//! Prototype : une seule région de 8 × 8 parcelles de 64 m de côté.

pub const GRID: i64 = 8;
pub const PARCEL_SIZE: f32 = 64.0;
pub const WORLD_SIZE: f32 = GRID as f32 * PARCEL_SIZE;
/// Prix de location d'une parcelle, débité à la prise de possession.
pub const PARCEL_PRICE: i64 = 100;

/// Identifiant de parcelle (1..=64) à partir de ses coordonnées de grille.
pub fn parcel_id(gx: i64, gy: i64) -> i64 {
    gy * GRID + gx + 1
}

/// Coordonnées de grille d'une parcelle.
pub fn grid_coords(id: i64) -> (i64, i64) {
    ((id - 1) % GRID, (id - 1) / GRID)
}

/// Parcelle qui contient le point (x, y) du monde.
pub fn parcel_at(x: f32, y: f32) -> i64 {
    let gx = ((x / PARCEL_SIZE).floor() as i64).clamp(0, GRID - 1);
    let gy = ((y / PARCEL_SIZE).floor() as i64).clamp(0, GRID - 1);
    parcel_id(gx, gy)
}

/// Centre d'une parcelle, pratique pour y téléporter un avatar.
pub fn parcel_center(id: i64) -> (f32, f32) {
    let (gx, gy) = grid_coords(id);
    (
        (gx as f32 + 0.5) * PARCEL_SIZE,
        (gy as f32 + 0.5) * PARCEL_SIZE,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aller_retour_coordonnees() {
        for id in 1..=GRID * GRID {
            let (x, y) = parcel_center(id);
            assert_eq!(parcel_at(x, y), id);
        }
    }

    #[test]
    fn bords_du_monde() {
        assert_eq!(parcel_at(-10.0, -10.0), 1);
        assert_eq!(parcel_at(10_000.0, 10_000.0), GRID * GRID);
    }
}
