# Terrava

Prototype de monde virtuel persistant en Rust, dans l'esprit de Second Life et
d'OpenSimulator, avec une différence clé : **les parcelles continuent de vivre
quand leur propriétaire est hors ligne**. Une boutique automatique vend, des
voisins laissent des messages, et plus tard des cultures pousseront, sans que
personne n'ait besoin de rester connecté.

> Statut : prototype technique. Un premier client 3D (Bevy), pas
> d'authentification réelle, une seule région de 8 × 8 parcelles.

## Démarrage rapide

Il faut Rust (édition 2024, donc rustc 1.85 ou plus récent).

```bash
# Terminal 1 : le serveur (API HTTP sur :8080, région QUIC sur :4433)
cargo run --bin terrava

# Terminal 2 : le scénario de démonstration
cargo run --bin terrava-client
```

Le client joue ce scénario :

1. Alice et Bob créent un compte (1000 pièces chacun).
2. Alice loue une parcelle (100 pièces) et y ouvre une boutique de pommes.
3. Bob laisse un message sur la parcelle d'Alice.
4. Alice est hors ligne. On attend 10 secondes réelles, soit 1 heure de jeu.
5. Le solde d'Alice a augmenté : la boutique a vendu pendant son absence.
6. Bob se connecte en QUIC au serveur de région et se téléporte chez Alice. La
   parcelle est chargée à la demande, rattrapée, et Bob voit la boutique et
   son message.

Exemple de sortie :

```
6. Solde d'Alice : 900 → 1145 pièces, sans s'être connectée
7. Bob se connecte au serveur de région en QUIC (127.0.0.1:4433)
   → entrée sur une parcelle (chargée à la demande) :
   Parcelle 1 (0, 0) — locataire : Alice
   Boutique : pomme à 5 pièces, stock 440, 60 vendu(s) au total
   Message de Bob : « Salut voisine, belles pommes ! »
   Instantané : Bob en (32.6, 32.0), parcelle 1
```

Tests : `cargo test`.

### Client 3D

Le dossier `client3d/` contient un premier client graphique (Bevy 0.20, il
faut rustc 1.97.1 ou plus récent : `rustup update`). Serveur lancé dans un
autre terminal, depuis la racine du dépôt :

```bash
cargo run -p terrava-3d -- Guy
```

Le nom sert de connexion (sans mot de passe pour l'instant) : le compte est
créé au premier lancement, puis retrouvé. Lancez un deuxième client avec un
autre nom pour voir deux avatars se croiser.

| Touche | Action |
|---|---|
| Z Q S D (W A S D en QWERTY) ou flèches | Marcher |
| Maj | Courir |
| A / E (Q / E en QWERTY) | Tourner la caméra |
| Molette | Zoom |
| Entrée | Parler (chat de région) |
| C | Louer la parcelle où l'on se trouve (100 pièces) |
| M | Se téléporter sur sa parcelle |
| Clic droit glissé | Tourner la caméra |
| B / T / V | Menus Construire, Terrain, Avatar |
| F | Centrer la caméra sur l'objet choisi (F à nouveau : revenir à l'avatar) |
| Suppr | Supprimer l'objet choisi |
| Échap | Désélectionner, puis fermer le menu |
| F1 / F2 maintenu | Avancer l'heure du jour / faire défiler les heures |
| P | Afficher ou masquer les limites de parcelle |

Le paysage est réaliste et entièrement généré par le programme (aucune
image ni modèle externe, donc aucun problème de licence) : relief partagé
avec le serveur (`src/terrain.rs`, une hauteur tous les 2 m), sol herbe,
terre, sable, roche et neige, mer au sud-est et montagnes au nord, ciel
physique (diffusion atmosphérique) avec soleil, lune, étoiles et cycle
jour/nuit suivant l'heure du jeu, ombres, brouillard lointain, forêts,
rochers, herbe, et avatars humanoïdes animés (`client3d/src/humanoid.rs`).

Pour vérifier le rendu sans jouer : `TERRAVA_CAPTURE=image.png` enregistre
une capture après 12 s puis quitte, `TERRAVA_HOUR=18` fixe l'heure,
`TERRAVA_CAMERA="x,y,z,cx,cy,cz"` place la caméra.

Ce qu'on voit : le terrain découpé en parcelles (vert : libre, or : à vous,
mauve : louée par quelqu'un d'autre), une maison sur chaque parcelle louée,
les étals des boutiques automatiques des parcelles visitées, et tous les
avatars connectés avec leur nom. Le serveur reste maître des positions : le
client envoie seulement la vitesse voulue et se recale en douceur sur les
instantanés reçus.

La première compilation de Bevy prend de 10 à 20 minutes ; les suivantes
quelques secondes. La police Inter (licence OFL, `client3d/assets/OFL.txt`)
est intégrée au binaire pour afficher les accents.

#### Menu d'édition (façon Second Life)

Une barre d'outils en bas de l'écran ouvre trois menus, et donne le zoom et le
centrage de la caméra.

- **Construire** : créer des objets (cube, sphère, cylindre, cône, tore)
  devant soi, les choisir d'un clic, les glisser à la souris (Maj : en
  hauteur), et les régler au pas près avec les boutons − / + : déplacer,
  pivoter (5°, 15°, 45° ou 90° selon le pas) ou étirer sur chaque axe.
  Couleur, duplication, suppression.
- **Terrain** : maintenir le clic gauche sur le sol pour élever, abaisser,
  lisser ou aplanir, avec quatre tailles de pinceau.
- **Avatar** : couleur de peau, de cheveux, du haut et du bas, coiffure ou
  chapeau, taille et carrure.

Tout passe par le serveur, qui enregistre en base (tables `prims`, `terrain`,
`appearances`) et renvoie les changements à tous les joueurs connectés. Le
serveur refuse de construire, modifier un objet ou modeler le terrain hors des
parcelles louées par le joueur. Le terraformage ne touche jamais les bords
d'une parcelle, partagés avec les voisins.

### Configuration (variables d'environnement)

| Variable | Défaut | Rôle |
|---|---|---|
| `TERRAVA_HTTP` | `0.0.0.0:8080` | Adresse de l'API HTTP |
| `TERRAVA_QUIC` | `0.0.0.0:4433` | Adresse du serveur de région (UDP) |
| `TERRAVA_DB` | `data/terrava.db` | Base SQLite |
| `TERRAVA_CERT` | `data/cert.der` | Certificat auto-signé généré au démarrage |
| `TERRAVA_TIME_ACCEL` | `360` | Accélération du temps de jeu (360 : 1 s réelle = 6 min de jeu) |
| `TERRAVA_WAIT_SECS` | `10` | (client) durée d'attente hors ligne |

## Architecture

OpenSimulator est un gros simulateur monolithique par région, plus un
ensemble de services centraux (« Robust »). Terrava garde cette séparation
mais découpe davantage, pour que chaque morceau puisse devenir un service à
part. Pour le prototype, tout tourne dans **un seul binaire**, et chaque
module correspond à un futur service.

```
                ┌───────────────────────────────┐
  clients ──────│  Serveur de région (QUIC)     │  src/region/
  (QUIC)        │  ECS bevy_ecs, 20 ticks/s     │
                │  parcelles chargées à la      │
                │  demande                      │
                └──────────────┬────────────────┘
                               │
  clients ──────┌──────────────┴────────────────┐
  (HTTP)        │  Services centraux (Axum)     │  src/api.rs
                │  comptes, cadastre, boutiques,│
                │  messages                     │
                └──────────────┬────────────────┘
                               │
                ┌──────────────┴────────────────┐
                │  Persistance (SQLite → Postgres) │  src/db.rs
                └──────────────┬────────────────┘
                               │
                ┌──────────────┴────────────────┐
                │  Simulation hors ligne        │  src/worker.rs
                │  (règlement différé)          │  src/offline.rs
                └───────────────────────────────┘
```

| Module | Rôle | Évolution prévue |
|---|---|---|
| `region/` | Simulation temps réel des avatars (bevy_ecs), réseau QUIC (quinn), chargement et déchargement des parcelles | Plusieurs processus, chacun gérant un groupe de parcelles ; physique Rapier ; WebTransport pour navigateur et mobile |
| `api.rs` | Services centraux HTTP | Service séparé, authentification par jeton |
| `db.rs` | Persistance SQLite | PostgreSQL (sqlx) |
| `offline.rs` | Calcul déterministe de ce qui s'est passé pendant l'absence | Cultures, artisanat, PNJ, événements de voisinage |
| `worker.rs` | Passage périodique sur les parcelles vides | Service séparé alimenté par une file (Postgres ou NATS) |
| `cadastre.rs` | Grille de parcelles | Plusieurs régions, cartes du monde |
| `protocol.rs` | Messages client ↔ serveur | Format binaire (bincode ou similaire) |

### La parcelle qui vit hors ligne

C'est le cœur de la différenciation. Plutôt que de faire tourner en
permanence une simulation pour chaque parcelle (coûteux), on stocke pour
chaque parcelle l'instant de son dernier règlement (`last_settled`). Quand
on a besoin de connaître son état (un visiteur entre, le propriétaire
consulte son solde, ou le worker passe), on calcule d'un coup tout ce qui
s'est passé depuis :

```
ventes = min(stock, durée écoulée × ventes par heure)
```

Ce calcul est **déterministe et idempotent** : le faire toutes les 5 minutes
ou une seule fois après 10 heures donne exactement le même résultat (testé
dans `offline.rs`). Une parcelle vide ne coûte donc rien en CPU, ce qui
permet d'en héberger des milliers sur un seul serveur mutualisé.

Quand une parcelle est chargée par le serveur de région (un avatar s'y
trouve), c'est la région qui la règle ; le worker l'ignore. À son
déchargement, elle repasse sous la responsabilité du worker.

### « Un serveur par joueur » ?

L'idée de départ était que chaque joueur achète un serveur partagé pour sa
parcelle. En pratique, Terrava héberge chaque parcelle sur un nœud mutualisé :
une parcelle inactive n'est qu'une ligne en base, et elle n'occupe de la
mémoire et du CPU que lorsque quelqu'un s'y trouve. C'est beaucoup moins cher
qu'un vrai serveur par joueur, et le joueur garde la même expérience : sa
parcelle lui appartient et elle est toujours « allumée ».

## API HTTP

| Méthode | Chemin | Corps | Effet |
|---|---|---|---|
| GET | `/time` | | Heure de jeu et accélération |
| POST | `/accounts` | `{"name"}` | Crée un compte (1000 pièces) |
| POST | `/login` | `{"name"}` | Retrouve le compte de ce nom, ou le crée |
| GET | `/accounts/{id}` | | Solde du compte |
| GET | `/parcels` | | Cadastre complet |
| GET | `/parcels/{id}` | | Vue de la parcelle, après rattrapage |
| POST | `/parcels/{id}/claim` | `{"account_id"}` | Loue une parcelle libre (100 pièces) |
| POST | `/parcels/{id}/shop` | `{"account_id","item","price","stock","rate_per_hour"}` | Installe une boutique automatique |
| POST | `/parcels/{id}/messages` | `{"account_id","text"}` | Laisse un message au voisin |

## Protocole de région (QUIC)

Le client ouvre un flux bidirectionnel et échange des trames JSON préfixées
par leur longueur (4 octets, big-endian).

- Client → serveur : `Hello`, `Move {vx, vy}`, `Teleport {parcel_id}`, `Chat {text}`
- Serveur → client : `Welcome`, `Snapshot` (5 par seconde), `ParcelEntered` (vue de la parcelle), `Chat`, `Error`

## Prochaines étapes possibles

1. Authentification (jetons signés) au lieu de l'identifiant de compte nu.
2. PostgreSQL et découpage en services (région, API, worker).
3. Objets posés sur la parcelle (glTF stockés sur S3), et une version
   navigateur ou mobile du client 3D (WebTransport).
4. Cultures et autres mécaniques hors ligne dans `offline.rs`.
5. Scripts utilisateurs dans une sandbox WASM (wasmtime) avec quotas.
6. Hébergement : un serveur dédié (Hetzner ou OVH) avec Docker.

## Licence

À définir.
