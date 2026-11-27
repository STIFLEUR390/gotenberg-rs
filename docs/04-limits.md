# 04 — Limites et points faibles constatés

Chaque point est adossé à une observation : documentation officielle, `go.mod`, arborescence du code de
`/home/herold/Projects/tauri/gotenberg`, ou comportement décrit dans les pages `/docs/operate/*`.

## 1. Trois moteurs, trois modèles de panne

Chromium, LibreOffice et litho sont des **processus/binaires hétérogènes** :

- Chromium est lancé et piloté via CDP (`chromedp`), un navigateur partagé par plusieurs conversions
  simultanées.
- LibreOffice est piloté via `lok` (LibreOfficeKit), un process par instance, redémarré après un dépassement
  mémoire (`--libreoffice-max-memory` → 422 + kill).
- litho est in-process.

Conséquence : trois mécanismes de limite, trois façons d'échouer, trois façons de redémarrer. Une limite
mémoire Chromium est **globale au navigateur** : « Gotenberg can't tell which page holds the memory: past the
limit, it restarts Chromium, and every conversion in flight answers 503 » (docs, `/docs/operate/limits`).
Un seul client fautif fait échouer les requêtes concurrentes des autres.

## 2. La mémoire n'est pas isolée par requête

Le seul garde-fou par requête est `--api-body-limit` (aucune limite par défaut). Les limites mémoire
(`--chromium-max-memory`, `--libreoffice-max-memory`) sont **par moteur**, pas par requête, et sont lues
toutes les 100 ms. Il n'existe donc aucun budget mémoire par appel : deux requêtes lourdes partagent le même
plafond et se tuent mutuellement.

Côté Go lui-même, la doc recommande de régler `GOMEMLIMIT` à la main sous la limite du conteneur, parce que
le GC rend la mémoire « a few minutes » après l'avoir libérée. C'est une contrainte de runtime exposée à
l'exploitant.

## 3. Timeout global, file incluse

`--api-timeout` vaut 30 s **file d'attente comprise**. Une requête qui attend un moteur 25 s puis a besoin de
20 s de conversion échoue en 503. Le temps d'attente est indistinguable du temps de calcul dans le contrat :
aucun en-tête ne dit « j'ai attendu 24 s en file ». Combiné à des files **illimitées par défaut**
(`--chromium-max-queue-size`, `--libreoffice-max-queue-size`), cela produit des 503 en cascade sous charge
plutôt qu'un rejet rapide en 429.

## 4. Pas de file persistante, pas de reprise

« Gotenberg keeps nothing between requests. It deletes a request's files once it answers. » C'est excellent
pour le passage à l'échelle horizontal, mais :

- pas de reprise après redémarrage d'un job long (signature, remediation d'un gros PDF) ;
- pas de retry côté serveur ;
- le webhook est la seule mécanique asynchrone, et il n'a **ni persistance ni réessai infini** : un
  `webhook.error` perdu l'est définitivement.

## 5. Le webhook est un demi-asynchrone

`Gotenberg-Webhook-Url` répond `204` immédiatement, mais le travail reste **dans le processus** : si le
conteneur redémarre, le résultat disparaît et aucun événement n'est émis. Il n'y a pas de « job id » à
interroger, pas d'endpoint de statut, pas de reprise. Un vrai mode asynchrone demanderait une file et un
stockage, ce que Gotenberg ne fait pas.

## 6. Ordre des fichiers imposé par le nom

Les stages traitent les PDF dans l'ordre **alphanumérique des noms**. L'ordre d'upload est ignoré. Deux
fichiers nommés `2.pdf` et `10.pdf` se trient `10.pdf` puis `2.pdf`. C'est documenté, mais c'est un piège
silencieux pour un merge ou un `stamp-pdf`.

## 7. Deux chemins pour le même résultat, un seul vérifié

Les champs `native*` (LibreOffice/Chromium) et les stages produisent le même effet, mais « Nothing checks what
the `native` fields produce ». Deux implémentations à maintenir, un seul chemin contrôlé, et des différences
de résultat selon la route choisie (`nativePdfa` a 4 niveaux, `remediate` en a 11).

## 8. PDF/A et PDF/UA : conformité non garantie

`remediate` répond **200 même si le PDF n'est pas conforme** ; l'information est dans un en-tête
(`Gotenberg-Remediation-Residual`). Un appelant qui ne lit pas cet en-tête croit avoir produit un PDF/A.
`aggressive` ne garantit rien non plus. Factur-X est traité en validation, la production de Factur-X complet
reste à la charge de l'appelant.

## 9. Signature : la réécriture détruit les signatures

Une quinzaine de stages réécrivent le fichier et **perdent les signatures** (sauf `dropSignatures`). Les
règles d'ordre interdisent `decrypt` + `sign` dans la même requête. Ce sont des contraintes réelles du format
PDF, mais le contrat les exprime par des 400 textuels, sans typage : un client ne peut pas savoir à l'avance,
sans lire la doc, quelles combinaisons sont légales.

## 10. Erreurs en texte brut

Tout échec renvoie du `text/plain`. Il n'y a ni code d'erreur stable, ni champ fautif structuré, ni index du
stage en échec, ni JSON d'erreur (RFC 9457). Les clients doivent parser des phrases anglaises. Pour une API
destinée à être appelée par des machines, c'est le défaut le plus coûteux à contourner.

## 11. Dépendance à un pin de navigateur

`go.mod` épingle `chromedp v0.14.2` avec un commentaire explicite : la v0.15 casse la peinture en mode
impression (rAF / ResizeObserver / IntersectionObserver muets → graphiques vides). Toute la production PDF
dépend donc du comportement d'un binaire de 300 Mo, non versionné dans le dépôt, dont les régressions se
découvrent en production.

## 12. Surface de sécurité à configurer

Par défaut : pas d'authentification, `downloadFrom` accepté, `deny-private-ips` **à `false`**, pas de limite
de corps. La doc insiste lourdement sur `/docs/operate/secure` parce que le produit est un SSRF et un
décompresseur de documents arbitraires par nature. Les garde-fous existent mais sont **opt-in**, ce qui est un
choix discutable pour une image à exposer.

Détail révélateur trouvé dans `pkg/gotenberg/allowlist.go` : l'audit des motifs d'allow-list (635 lignes,
détection de regex qui ouvrent un hôte entier, de caractères traversants `@?#`) ne produit **qu'un
avertissement au démarrage** (`flags.go:180`), jamais un refus. Une allow-list dangereuse est signalée et
acceptée.

## 13. Observabilité : bonne base, rien d'exploitable seul

OpenTelemetry (traces, métriques, logs) en **push OTLP**, `/debug` (désactivé par défaut). Mais :

- **aucune route `/metrics`** : sans collecteur OTel + Prometheus + Grafana, l'exploitant n'a que des logs ;
- pas de span par stage dans le contrat public (le résultat est un fichier, pas un rapport d'exécution) ;
- pas de compteur de progression ;
- `--api-disable-*-route-telemetry` par défaut à `true` sur les routes système, ce qui masque les sondes de
  santé dans les traces.

## 14. Coût de l'image

Chromium + LibreOffice + polices = image de plusieurs centaines de Mo, à multiplier par le nombre de replicas.
Le temps de démarrage est dominé par le lancement de Chromium et de LibreOffice, d'où le réglage
`--*-start-timeout` et les « warm-up » décrits dans `/docs/operate/production`.

## 15. Pas de SDK officiel typé

Seule la spec OpenAPI est officielle ; les clients sont communautaires. Aucun typage des stages au niveau du
contrat (tout est `json`), donc aucune validation côté client générée.

---

Ce que ces limites impliquent pour une réimplémentation Rust : garder **le contrat** (routes, champs,
en-têtes), et corriger **l'intérieur** — budget mémoire par requête, file bornée avec 429 immédiat, erreurs
JSON structurées, un seul chemin d'exécution vérifié, spans par stage. C'est l'objet de
`docs/05-improvements.md`.
