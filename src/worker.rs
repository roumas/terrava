//! Service de simulation asynchrone : passe régulièrement sur les parcelles
//! vides pour les faire avancer (ventes, plus tard cultures, etc.).
//!
//! Comme le calcul est différé et idempotent, ce passage n'est pas
//! indispensable à la cohérence : il sert à créditer les joueurs même si
//! personne ne consulte leur parcelle. En production il deviendrait un
//! service séparé alimenté par une file de tâches (Postgres ou NATS).

use std::time::Duration;

use crate::AppState;

pub async fn run(state: AppState, every: Duration) {
    let mut interval = tokio::time::interval(every);
    loop {
        interval.tick().await;
        let active = state.active_parcels.lock().unwrap().clone();
        match state.db.settle_inactive(&active, state.clock.now()) {
            Ok(done) => {
                let sold: i64 = done.iter().map(|(_, s)| s.units_sold).sum();
                if sold > 0 {
                    tracing::info!(
                        parcelles = done.len(),
                        ventes = sold,
                        "règlement hors ligne"
                    );
                }
            }
            Err(e) => tracing::error!("règlement hors ligne : {e:#}"),
        }
    }
}
