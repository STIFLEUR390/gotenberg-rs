# Sentry / Rustrak

Le binaire envoie ses erreurs et ses logs `WARN`/`ERROR` à un collecteur compatible Sentry —
ici Rustrak, `https://rustrak-api.applix.fr`, projet **9** `gotenberg-rs`.

## Configuration

| Flag | Env | Défaut | Effet |
|---|---|---|---|
| `--sentry-dsn` | `SENTRY_DSN` | — | sans DSN, le client n'est jamais initialisé : rien ne sort |
| `--sentry-environment` | `SENTRY_ENVIRONMENT` | `production` | tag `environment` de chaque événement |
| `--sentry-release` | `SENTRY_RELEASE` | `gotenberg-rs@<version>` | tag `release` de chaque événement |

Le DSN est un **secret** : il ne va jamais dans le dépôt (`AGENTS.md`). En compose :
`SENTRY_DSN: ${SENTRY_DSN:-}`. Un DSN vide est traité comme absent.

## Ce qui est envoyé

- **Un événement par 5xx reportable** (`src/error.rs`, `report`) : statut, titre stable par type
  d'erreur, `detail` complet en `extra`, tags `http.status` et `gotenberg.trace`.
- **Les logs `WARN` et `ERROR`** via `sentry_tracing::ErrorLayer` ; les `INFO` (une ligne par requête)
  restent en console.
- **Les panics** via l'intégration `sentry-panic`, en plus du `500` que le handler renvoie.

Ne partent **pas** :

- les `4xx` (erreur du client, pas un incident) ;
- les `501` — c'est l'état déclaré des routes dont le moteur n'est pas écrit ; les envoyer produirait un
  événement par requête de conversion et noierait les vraies pannes ;
- le corps des requêtes, le contenu des fichiers, `Authorization`, les cookies : `send_default_pii`
  est à `false` et rien de tout cela n'est attaché aux événements.

## Rétention

La purge est un réglage **serveur** de Rustrak (job quotidien, 01:00), pas du binaire. État constaté le
27/11/2026 (`sentry-online get_retention`) :

```json
{ "events_days": 90, "logs_days": 7, "transactions_days": 90 }
```

L'objectif du projet est **7 jours pour les événements**. Le passer à 7 touche **tous** les projets de
l'instance (`nkap-nuxt`, `kwiktalk-convex`, `rustfs config`, …) : c'est une décision d'exploitation, pas
un changement de ce dépôt (Kanéo #33).

## Vérifier l'intégration

Depuis un agent, avec le MCP `sentry-online` : `list_projects` (projet 9 `gotenberg-rs`), puis
`list_issues` / `list_events` / `list_logs`.

Pour produire un vrai `500` sans casser le service :

```bash
TMPDIR=/nonexistent SENTRY_DSN=… ./gotenberg-rs --api-port 3000
curl -X POST localhost:3000/forms/pdf/merge -F files=@a.pdf   # 500, répertoire temp impossible
```

Un `POST` normal sur une route sans moteur doit renvoyer `501` **sans** créer d'événement.
