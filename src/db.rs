//! Persistance (SQLite pour le prototype, PostgreSQL ensuite).
//!
//! Une seule connexion protégée par un mutex : suffisant pour un prototype.
//! Le passage à Postgres (sqlx + pool) ne change pas l'interface de ce module.

use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    cadastre::{self, GRID, PARCEL_PRICE},
    offline,
    protocol::{
        Account, Appearance, Message, Parcel, ParcelView, Prim, PrimShape, Settlement, Shop,
        TerraformTool, TerrainPatch,
    },
    terraform,
};

/// Nombre maximal d'objets par parcelle.
pub const MAX_PRIMS_PER_PARCEL: i64 = 500;

pub const STARTING_COINS: i64 = 1000;

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS accounts (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    coins INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS parcels (
    id INTEGER PRIMARY KEY,
    gx INTEGER NOT NULL,
    gy INTEGER NOT NULL,
    owner_id INTEGER REFERENCES accounts(id)
);
CREATE TABLE IF NOT EXISTS shops (
    parcel_id INTEGER PRIMARY KEY REFERENCES parcels(id),
    item TEXT NOT NULL,
    price INTEGER NOT NULL,
    stock INTEGER NOT NULL,
    rate_per_hour REAL NOT NULL,
    carry REAL NOT NULL DEFAULT 0,
    last_settled INTEGER NOT NULL,
    total_sold INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    parcel_id INTEGER NOT NULL REFERENCES parcels(id),
    author TEXT NOT NULL,
    text TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS prims (
    id INTEGER PRIMARY KEY,
    parcel_id INTEGER NOT NULL REFERENCES parcels(id),
    owner_id INTEGER NOT NULL REFERENCES accounts(id),
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS prims_parcel ON prims(parcel_id);
CREATE TABLE IF NOT EXISTS terrain (
    parcel_id INTEGER PRIMARY KEY REFERENCES parcels(id),
    heights TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS appearances (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id),
    data TEXT NOT NULL
);
";

/// Partie d'un objet stockée en JSON (le reste est dans des colonnes).
#[derive(serde::Serialize, serde::Deserialize)]
struct PrimData {
    shape: PrimShape,
    pos: [f32; 3],
    rot: [f32; 4],
    scale: [f32; 3],
    color: [f32; 3],
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM parcels", [], |r| r.get(0))?;
        if count == 0 {
            for gy in 0..GRID {
                for gx in 0..GRID {
                    conn.execute(
                        "INSERT INTO parcels (id, gx, gy) VALUES (?1, ?2, ?3)",
                        params![cadastre::parcel_id(gx, gy), gx, gy],
                    )?;
                }
            }
        }
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.0.lock().expect("mutex base de données empoisonné")
    }

    /// Instant de jeu le plus récent déjà enregistré (pour l'horloge).
    pub fn latest_time(&self) -> Result<i64> {
        Ok(self
            .conn()
            .query_row(
                "SELECT MAX(t) FROM (SELECT MAX(last_settled) AS t FROM shops
                                 UNION ALL SELECT MAX(at) FROM messages)",
                [],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .unwrap_or(0))
    }

    // ---- Comptes ---------------------------------------------------------

    pub fn create_account(&self, name: &str) -> Result<Account> {
        let name = name.trim();
        if name.is_empty() || name.len() > 32 {
            bail!("nom invalide");
        }
        let conn = self.conn();
        conn.execute(
            "INSERT INTO accounts (name, coins) VALUES (?1, ?2)",
            params![name, STARTING_COINS],
        )
        .map_err(|_| anyhow!("ce nom est déjà pris"))?;
        Ok(Account {
            id: conn.last_insert_rowid(),
            name: name.to_string(),
            coins: STARTING_COINS,
        })
    }

    /// Retrouve un compte par son nom, ou le crée s'il n'existe pas.
    pub fn login(&self, name: &str) -> Result<Account> {
        let trimmed = name.trim();
        let existing = self
            .conn()
            .query_row(
                "SELECT id, name, coins FROM accounts WHERE name = ?1",
                [trimmed],
                |r| {
                    Ok(Account {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        coins: r.get(2)?,
                    })
                },
            )
            .optional()?;
        match existing {
            Some(a) => Ok(a),
            None => self.create_account(trimmed),
        }
    }

    pub fn account(&self, id: i64) -> Result<Option<Account>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, name, coins FROM accounts WHERE id = ?1",
                [id],
                |r| {
                    Ok(Account {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        coins: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    // ---- Parcelles -------------------------------------------------------

    pub fn parcels(&self) -> Result<Vec<Parcel>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT p.id, p.gx, p.gy, p.owner_id, a.name FROM parcels p
             LEFT JOIN accounts a ON a.id = p.owner_id ORDER BY p.id",
        )?;
        let rows = stmt.query_map([], row_to_parcel)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn parcel(conn: &Connection, id: i64) -> Result<Option<Parcel>> {
        Ok(conn
            .query_row(
                "SELECT p.id, p.gx, p.gy, p.owner_id, a.name FROM parcels p
                 LEFT JOIN accounts a ON a.id = p.owner_id WHERE p.id = ?1",
                [id],
                row_to_parcel,
            )
            .optional()?)
    }

    /// Location d'une parcelle libre par un joueur.
    pub fn claim_parcel(&self, parcel_id: i64, account_id: i64) -> Result<Parcel> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let parcel = Self::parcel(&tx, parcel_id)?.ok_or_else(|| anyhow!("parcelle inconnue"))?;
        if parcel.owner_id.is_some() {
            bail!("parcelle déjà louée");
        }
        let changed = tx.execute(
            "UPDATE accounts SET coins = coins - ?1 WHERE id = ?2 AND coins >= ?1",
            params![PARCEL_PRICE, account_id],
        )?;
        if changed == 0 {
            bail!("compte inconnu ou pièces insuffisantes ({PARCEL_PRICE} requises)");
        }
        tx.execute(
            "UPDATE parcels SET owner_id = ?1 WHERE id = ?2",
            params![account_id, parcel_id],
        )?;
        let parcel = Self::parcel(&tx, parcel_id)?.expect("parcelle existante");
        tx.commit()?;
        Ok(parcel)
    }

    /// Installe (ou remplace) la boutique automatique d'une parcelle.
    #[allow(clippy::too_many_arguments)]
    pub fn set_shop(
        &self,
        parcel_id: i64,
        account_id: i64,
        item: &str,
        price: i64,
        stock: i64,
        rate_per_hour: f64,
        now: i64,
    ) -> Result<Shop> {
        if price < 0 || stock < 0 || !(0.0..=10_000.0).contains(&rate_per_hour) {
            bail!("paramètres de boutique invalides");
        }
        // On règle d'abord l'ancienne boutique pour ne pas perdre ses ventes.
        self.settle_parcel(parcel_id, now)?;
        let conn = self.conn();
        let parcel = Self::parcel(&conn, parcel_id)?.ok_or_else(|| anyhow!("parcelle inconnue"))?;
        if parcel.owner_id != Some(account_id) {
            bail!("seul le locataire peut installer une boutique");
        }
        conn.execute(
            "INSERT INTO shops (parcel_id, item, price, stock, rate_per_hour, carry, last_settled, total_sold)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, 0)
             ON CONFLICT(parcel_id) DO UPDATE SET item = ?2, price = ?3, stock = ?4,
                 rate_per_hour = ?5, carry = 0, last_settled = ?6",
            params![parcel_id, item, price, stock, rate_per_hour, now],
        )?;
        Ok(Self::shop(&conn, parcel_id)?.expect("boutique créée"))
    }

    fn shop(conn: &Connection, parcel_id: i64) -> Result<Option<Shop>> {
        Ok(conn
            .query_row(
                "SELECT parcel_id, item, price, stock, rate_per_hour, carry, last_settled, total_sold
                 FROM shops WHERE parcel_id = ?1",
                [parcel_id],
                |r| {
                    Ok(Shop {
                        parcel_id: r.get(0)?,
                        item: r.get(1)?,
                        price: r.get(2)?,
                        stock: r.get(3)?,
                        rate_per_hour: r.get(4)?,
                        carry: r.get(5)?,
                        last_settled: r.get(6)?,
                        total_sold: r.get(7)?,
                    })
                },
            )
            .optional()?)
    }

    // ---- Messages de voisins ----------------------------------------------

    pub fn post_message(
        &self,
        parcel_id: i64,
        author: &str,
        text: &str,
        now: i64,
    ) -> Result<Message> {
        let text = text.trim();
        if text.is_empty() || text.len() > 500 {
            bail!("message vide ou trop long");
        }
        let conn = self.conn();
        if Self::parcel(&conn, parcel_id)?.is_none() {
            bail!("parcelle inconnue");
        }
        conn.execute(
            "INSERT INTO messages (parcel_id, author, text, at) VALUES (?1, ?2, ?3, ?4)",
            params![parcel_id, author, text, now],
        )?;
        Ok(Message {
            id: conn.last_insert_rowid(),
            parcel_id,
            author: author.to_string(),
            text: text.to_string(),
            at: now,
        })
    }

    fn messages(conn: &Connection, parcel_id: i64) -> Result<Vec<Message>> {
        let mut stmt = conn.prepare(
            "SELECT id, parcel_id, author, text, at FROM messages
             WHERE parcel_id = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let rows = stmt.query_map([parcel_id], |r| {
            Ok(Message {
                id: r.get(0)?,
                parcel_id: r.get(1)?,
                author: r.get(2)?,
                text: r.get(3)?,
                at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ---- Simulation asynchrone --------------------------------------------

    /// Rattrape tout ce qui s'est passé sur la parcelle depuis le dernier
    /// règlement et crédite le locataire. Sans effet s'il n'y a pas de boutique.
    pub fn settle_parcel(&self, parcel_id: i64, now: i64) -> Result<Option<Settlement>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(mut shop) = Self::shop(&tx, parcel_id)? else {
            return Ok(None);
        };
        let settlement = offline::settle_shop(&mut shop, now);
        tx.execute(
            "UPDATE shops SET stock = ?1, carry = ?2, last_settled = ?3, total_sold = ?4
             WHERE parcel_id = ?5",
            params![
                shop.stock,
                shop.carry,
                shop.last_settled,
                shop.total_sold,
                parcel_id
            ],
        )?;
        if settlement.revenue > 0 {
            tx.execute(
                "UPDATE accounts SET coins = coins + ?1
                 WHERE id = (SELECT owner_id FROM parcels WHERE id = ?2)",
                params![settlement.revenue, parcel_id],
            )?;
        }
        tx.commit()?;
        Ok(Some(settlement))
    }

    /// Règle toutes les parcelles qui ne sont pas chargées par un serveur de
    /// région (celles-ci sont réglées par la région elle-même).
    pub fn settle_inactive(
        &self,
        active: &HashSet<i64>,
        now: i64,
    ) -> Result<Vec<(i64, Settlement)>> {
        let ids: Vec<i64> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT parcel_id FROM shops")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        let mut out = Vec::new();
        for id in ids.into_iter().filter(|id| !active.contains(id)) {
            if let Some(s) = self.settle_parcel(id, now)? {
                out.push((id, s));
            }
        }
        Ok(out)
    }

    /// Vue complète d'une parcelle, après rattrapage.
    pub fn parcel_view(&self, parcel_id: i64, now: i64) -> Result<Option<ParcelView>> {
        let settlement = self.settle_parcel(parcel_id, now)?;
        let conn = self.conn();
        let Some(parcel) = Self::parcel(&conn, parcel_id)? else {
            return Ok(None);
        };
        Ok(Some(ParcelView {
            parcel,
            shop: Self::shop(&conn, parcel_id)?,
            messages: Self::messages(&conn, parcel_id)?,
            settlement,
        }))
    }

    // ---- Construction ----------------------------------------------------

    /// Vérifie que le joueur est locataire de la parcelle sous (x, y) du sol.
    fn owned_parcel_at(conn: &Connection, account_id: i64, x: f32, y: f32) -> Result<i64> {
        if !(x.is_finite() && y.is_finite())
            || !(0.0..cadastre::WORLD_SIZE).contains(&x)
            || !(0.0..cadastre::WORLD_SIZE).contains(&y)
        {
            bail!("hors de la région");
        }
        let id = cadastre::parcel_at(x, y);
        let parcel = Self::parcel(conn, id)?.ok_or_else(|| anyhow!("parcelle inconnue"))?;
        if parcel.owner_id != Some(account_id) {
            bail!("vous ne pouvez construire que sur votre propre parcelle (parcelle {id})");
        }
        Ok(id)
    }

    pub fn prims(&self) -> Result<Vec<Prim>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, parcel_id, owner_id, data FROM prims ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, parcel_id, owner_id, data) = row?;
            let d: PrimData = serde_json::from_str(&data)?;
            out.push(Prim {
                id,
                parcel_id,
                owner_id,
                shape: d.shape,
                pos: d.pos,
                rot: d.rot,
                scale: d.scale,
                color: d.color,
            });
        }
        Ok(out)
    }

    fn prim(conn: &Connection, id: i64) -> Result<Option<(i64, i64)>> {
        Ok(conn
            .query_row(
                "SELECT parcel_id, owner_id FROM prims WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    fn prim_json(p: &Prim) -> Result<String> {
        Ok(serde_json::to_string(&PrimData {
            shape: p.shape,
            pos: p.pos,
            rot: p.rot,
            scale: p.scale,
            color: p.color,
        })?)
    }

    /// Crée un objet sur la parcelle du joueur située sous `prim.pos`.
    pub fn create_prim(&self, account_id: i64, mut prim: Prim) -> Result<Prim> {
        prim.sanitize();
        let conn = self.conn();
        let parcel_id = Self::owned_parcel_at(&conn, account_id, prim.pos[0], prim.pos[2])?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM prims WHERE parcel_id = ?1",
            [parcel_id],
            |r| r.get(0),
        )?;
        if count >= MAX_PRIMS_PER_PARCEL {
            bail!("limite de {MAX_PRIMS_PER_PARCEL} objets atteinte sur cette parcelle");
        }
        prim.parcel_id = parcel_id;
        prim.owner_id = account_id;
        conn.execute(
            "INSERT INTO prims (parcel_id, owner_id, data) VALUES (?1, ?2, ?3)",
            params![parcel_id, account_id, Self::prim_json(&prim)?],
        )?;
        prim.id = conn.last_insert_rowid();
        Ok(prim)
    }

    /// Modifie un objet. Il doit être sur une parcelle du joueur, et y rester
    /// (on peut le déplacer d'une de ses parcelles à une autre).
    pub fn update_prim(&self, account_id: i64, mut prim: Prim) -> Result<Prim> {
        prim.sanitize();
        let conn = self.conn();
        let (old_parcel, owner_id) =
            Self::prim(&conn, prim.id)?.ok_or_else(|| anyhow!("objet introuvable"))?;
        let old = Self::parcel(&conn, old_parcel)?.ok_or_else(|| anyhow!("parcelle inconnue"))?;
        if old.owner_id != Some(account_id) {
            bail!("cet objet est sur la parcelle de quelqu'un d'autre");
        }
        let parcel_id = Self::owned_parcel_at(&conn, account_id, prim.pos[0], prim.pos[2])?;
        prim.parcel_id = parcel_id;
        prim.owner_id = owner_id;
        conn.execute(
            "UPDATE prims SET parcel_id = ?1, data = ?2 WHERE id = ?3",
            params![parcel_id, Self::prim_json(&prim)?, prim.id],
        )?;
        Ok(prim)
    }

    pub fn delete_prim(&self, account_id: i64, id: i64) -> Result<()> {
        let conn = self.conn();
        let (parcel_id, _) = Self::prim(&conn, id)?.ok_or_else(|| anyhow!("objet introuvable"))?;
        let parcel = Self::parcel(&conn, parcel_id)?.ok_or_else(|| anyhow!("parcelle inconnue"))?;
        if parcel.owner_id != Some(account_id) {
            bail!("cet objet est sur la parcelle de quelqu'un d'autre");
        }
        conn.execute("DELETE FROM prims WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Objet tel qu'il est enregistré (pour annuler une modification refusée).
    pub fn prim_by_id(&self, id: i64) -> Result<Option<Prim>> {
        Ok(self.prims()?.into_iter().find(|p| p.id == id))
    }

    // ---- Terrain ---------------------------------------------------------

    /// Toutes les parcelles dont le relief a été modifié.
    pub fn terrain_patches(&self) -> Result<Vec<TerrainPatch>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT parcel_id, heights FROM terrain ORDER BY parcel_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (parcel_id, heights) = row?;
            out.push(TerrainPatch {
                parcel_id,
                heights: serde_json::from_str(&heights)?,
            });
        }
        Ok(out)
    }

    fn terrain_patch(conn: &Connection, parcel_id: i64) -> Result<Vec<f32>> {
        let stored: Option<String> = conn
            .query_row(
                "SELECT heights FROM terrain WHERE parcel_id = ?1",
                [parcel_id],
                |r| r.get(0),
            )
            .optional()?;
        match stored {
            Some(s) => {
                let h: Vec<f32> = serde_json::from_str(&s)?;
                if h.len() == terraform::PATCH_RES * terraform::PATCH_RES {
                    return Ok(h);
                }
                Ok(terraform::base_patch(parcel_id))
            }
            None => Ok(terraform::base_patch(parcel_id)),
        }
    }

    /// Un coup de pinceau de terraformage sur la parcelle du joueur.
    /// Retourne le nouveau relief de la parcelle, ou `None` si rien n'a changé.
    pub fn terraform(
        &self,
        account_id: i64,
        tool: TerraformTool,
        x: f32,
        y: f32,
        radius: f32,
    ) -> Result<Option<TerrainPatch>> {
        let conn = self.conn();
        let parcel_id = Self::owned_parcel_at(&conn, account_id, x, y)
            .map_err(|_| anyhow!("vous ne pouvez modeler que le terrain de votre parcelle"))?;
        let mut heights = Self::terrain_patch(&conn, parcel_id)?;
        if !terraform::apply_brush(&mut heights, parcel_id, tool, x, y, radius) {
            return Ok(None);
        }
        conn.execute(
            "INSERT INTO terrain (parcel_id, heights) VALUES (?1, ?2)
             ON CONFLICT(parcel_id) DO UPDATE SET heights = ?2",
            params![parcel_id, serde_json::to_string(&heights)?],
        )?;
        Ok(Some(TerrainPatch { parcel_id, heights }))
    }

    // ---- Apparence -------------------------------------------------------

    pub fn appearance(&self, account_id: i64) -> Result<Appearance> {
        let stored: Option<String> = self
            .conn()
            .query_row(
                "SELECT data FROM appearances WHERE account_id = ?1",
                [account_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(stored
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_appearance(&self, account_id: i64, mut a: Appearance) -> Result<Appearance> {
        a.sanitize();
        self.conn().execute(
            "INSERT INTO appearances (account_id, data) VALUES (?1, ?2)
             ON CONFLICT(account_id) DO UPDATE SET data = ?2",
            params![account_id, serde_json::to_string(&a)?],
        )?;
        Ok(a)
    }
}

fn row_to_parcel(r: &rusqlite::Row<'_>) -> rusqlite::Result<Parcel> {
    Ok(Parcel {
        id: r.get(0)?,
        gx: r.get(1)?,
        gy: r.get(2)?,
        owner_id: r.get(3)?,
        owner_name: r.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_boutique_rapporte_hors_ligne() -> Result<()> {
        let db = Db::open_in_memory()?;
        let alice = db.create_account("Alice")?;
        db.claim_parcel(10, alice.id)?;
        db.set_shop(10, alice.id, "pomme", 5, 100, 10.0, 0)?;
        // Personne ne se connecte pendant 4 heures de jeu…
        let view = db.parcel_view(10, 4 * 3600)?.unwrap();
        assert_eq!(view.settlement.unwrap().units_sold, 40);
        assert_eq!(view.shop.unwrap().stock, 60);
        let alice = db.account(alice.id)?.unwrap();
        assert_eq!(alice.coins, STARTING_COINS - PARCEL_PRICE + 200);
        Ok(())
    }

    #[test]
    fn location_exclusive() -> Result<()> {
        let db = Db::open_in_memory()?;
        let a = db.create_account("A")?;
        let b = db.create_account("B")?;
        db.claim_parcel(1, a.id)?;
        assert!(db.claim_parcel(1, b.id).is_err());
        assert!(db.set_shop(1, b.id, "x", 1, 1, 1.0, 0).is_err());
        Ok(())
    }

    #[test]
    fn connexion_par_nom() -> Result<()> {
        let db = Db::open_in_memory()?;
        let a = db.login("Guy")?;
        let b = db.login(" Guy ")?;
        assert_eq!(a.id, b.id);
        assert_ne!(db.login("Zoé")?.id, a.id);
        Ok(())
    }

    fn prim_a(x: f32, y: f32) -> Prim {
        Prim {
            id: 0,
            parcel_id: 0,
            owner_id: 0,
            shape: PrimShape::Cube,
            pos: [x, 0.5, y],
            rot: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            color: [0.5; 3],
        }
    }

    #[test]
    fn construire_seulement_chez_soi() -> Result<()> {
        let db = Db::open_in_memory()?;
        let a = db.create_account("A")?;
        let b = db.create_account("B")?;
        db.claim_parcel(1, a.id)?;
        db.claim_parcel(2, b.id)?;
        // A construit chez lui (parcelle 1 : x et y entre 0 et 64).
        let mut p = db.create_prim(a.id, prim_a(10.0, 10.0))?;
        assert_eq!(p.parcel_id, 1);
        // Mais pas chez B (parcelle 2 : x entre 64 et 128), ni sur une libre.
        assert!(db.create_prim(a.id, prim_a(70.0, 10.0)).is_err());
        assert!(db.create_prim(a.id, prim_a(200.0, 200.0)).is_err());
        // B ne peut ni modifier ni supprimer l'objet de A.
        p.pos = [20.0, 1.0, 20.0];
        assert!(db.update_prim(b.id, p.clone()).is_err());
        assert!(db.delete_prim(b.id, p.id).is_err());
        // A ne peut pas le pousser chez B.
        let mut chez_b = p.clone();
        chez_b.pos[0] = 70.0;
        assert!(db.update_prim(a.id, chez_b).is_err());
        let moved = db.update_prim(a.id, p.clone())?;
        assert_eq!(db.prims()?, vec![moved]);
        db.delete_prim(a.id, p.id)?;
        assert!(db.prims()?.is_empty());
        Ok(())
    }

    #[test]
    fn terraformer_seulement_chez_soi() -> Result<()> {
        let db = Db::open_in_memory()?;
        let a = db.create_account("A")?;
        db.claim_parcel(1, a.id)?;
        assert!(
            db.terraform(a.id, TerraformTool::Raise, 100.0, 10.0, 5.0)
                .is_err()
        );
        let patch = db
            .terraform(a.id, TerraformTool::Raise, 32.0, 32.0, 5.0)?
            .unwrap();
        assert_eq!(patch.parcel_id, 1);
        assert_eq!(db.terrain_patches()?, vec![patch]);
        Ok(())
    }

    #[test]
    fn apparence_enregistree() -> Result<()> {
        let db = Db::open_in_memory()?;
        let a = db.create_account("A")?;
        assert_eq!(db.appearance(a.id)?, Appearance::default());
        let mut look = Appearance::default();
        look.height = 5.0; // hors bornes : ramené à la taille maximale
        look.hair_style = 2;
        let saved = db.set_appearance(a.id, look)?;
        assert_eq!(saved.height, Appearance::MAX_HEIGHT);
        assert_eq!(db.appearance(a.id)?, saved);
        Ok(())
    }
}
