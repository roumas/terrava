//! Simulation asynchrone : la parcelle continue de vivre hors ligne.
//!
//! Rien ne tourne en continu pour une parcelle vide. On calcule « après coup »
//! ce qui s'est passé depuis le dernier règlement (`last_settled`), au moment
//! où quelqu'un la regarde, y entre, ou lors du passage périodique du worker.
//! Ce calcul est déterministe et idempotent : l'appeler deux fois au même
//! instant ne vend rien de plus.

use crate::protocol::{Settlement, Shop};

/// Fait avancer une boutique automatique jusqu'à `now`.
///
/// La boutique vend `rate_per_hour` unités par heure de jeu tant qu'il reste
/// du stock. Les fractions d'unité sont conservées dans `carry` pour ne rien
/// perdre entre deux règlements rapprochés.
pub fn settle_shop(shop: &mut Shop, now: i64) -> Settlement {
    let elapsed = now - shop.last_settled;
    if elapsed <= 0 {
        return Settlement::default();
    }
    shop.last_settled = now;
    if shop.stock <= 0 || shop.rate_per_hour <= 0.0 {
        shop.carry = 0.0;
        return Settlement {
            elapsed_secs: elapsed,
            ..Default::default()
        };
    }

    let progress = shop.carry + elapsed as f64 / 3600.0 * shop.rate_per_hour;
    // Petite tolérance pour absorber les erreurs d'arrondi flottant cumulées.
    let units = ((progress + 1e-9).floor() as i64).min(shop.stock);
    shop.stock -= units;
    shop.carry = if shop.stock == 0 {
        0.0
    } else {
        (progress - units as f64).max(0.0)
    };
    shop.total_sold += units;

    Settlement {
        elapsed_secs: elapsed,
        units_sold: units,
        revenue: units * shop.price,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop(stock: i64, rate: f64) -> Shop {
        Shop {
            parcel_id: 1,
            item: "pomme".into(),
            price: 5,
            stock,
            rate_per_hour: rate,
            carry: 0.0,
            last_settled: 0,
            total_sold: 0,
        }
    }

    #[test]
    fn vend_au_prorata_du_temps() {
        let mut s = shop(100, 10.0);
        let r = settle_shop(&mut s, 3 * 3600);
        assert_eq!(r.units_sold, 30);
        assert_eq!(r.revenue, 150);
        assert_eq!(s.stock, 70);
    }

    #[test]
    fn idempotent() {
        let mut s = shop(100, 10.0);
        settle_shop(&mut s, 3600);
        let r = settle_shop(&mut s, 3600);
        assert_eq!(r.units_sold, 0);
    }

    #[test]
    fn decoupage_equivalent() {
        // Régler toutes les 5 minutes ou une seule fois donne le même total.
        let mut a = shop(1000, 7.0);
        let mut b = shop(1000, 7.0);
        for t in (300..=36_000).step_by(300) {
            settle_shop(&mut a, t);
        }
        settle_shop(&mut b, 36_000);
        assert_eq!(a.total_sold, b.total_sold);
        assert_eq!(a.total_sold, 70);
    }

    #[test]
    fn plafonne_au_stock() {
        let mut s = shop(5, 10.0);
        let r = settle_shop(&mut s, 10 * 3600);
        assert_eq!(r.units_sold, 5);
        assert_eq!(s.stock, 0);
    }
}
