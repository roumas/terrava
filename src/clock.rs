//! Horloge de jeu, éventuellement accélérée pour les démos.
//!
//! Le temps de jeu est exprimé en secondes Unix. Avec une accélération de 360,
//! une seconde réelle correspond à six minutes de jeu.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct GameClock {
    start_real: Instant,
    start_game: i64,
    accel: f64,
}

impl GameClock {
    /// `min_start` permet de ne jamais repartir en arrière par rapport à ce qui
    /// est déjà stocké en base (l'horloge accélérée peut avoir pris de l'avance).
    pub fn new(accel: f64, min_start: i64) -> Self {
        let real_now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self {
            start_real: Instant::now(),
            start_game: real_now.max(min_start),
            accel,
        }
    }

    pub fn now(&self) -> i64 {
        self.start_game + (self.start_real.elapsed().as_secs_f64() * self.accel) as i64
    }

    pub fn accel(&self) -> f64 {
        self.accel
    }
}
