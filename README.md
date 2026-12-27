# Strata Graphics

**Habillage broadcast temps réel, plugin de Strata Core.** Strata Graphics dessine les habillages d'antenne (synthés, bandeaux, scores, classements, murs de messages…) à partir de modèles conçus dans le navigateur, les alimente avec des données en direct et les envoie aux destinations du Core (SDI, ST 2110, NDI, flux réseau) en fill + key, ou en page HTML5 servie par le Core.

Linux. Installé, lancé, mis à jour et protégé par Strata Core : comptes, droits, sources et destinations sont ceux du Core.

![Page d'accueil : les projets](docs/screenshots/home.png)

## Sommaire

1. [Vue d'ensemble](#1-vue-densemble)
2. [Installation](#2-installation)
3. [Premiers pas](#3-premiers-pas)
4. [Projets et ressources](#4-projets-et-ressources)
5. [Designer](#5-designer)
6. [Opérateur](#6-opérateur)
7. [Données](#7-données)
8. [Réseaux sociaux](#8-réseaux-sociaux)
9. [Diffusion](#9-diffusion)
10. [Automatisation](#10-automatisation)
11. [Intégrations et API](#11-intégrations-et-api)
12. [Développement](#12-développement)
13. [Documentation complémentaire](#13-documentation-complémentaire)

---

## 1. Vue d'ensemble

### 1.1 La chaîne de production

```
 Designer ──► modèles publiés ──► Opérateur ──► chaîne ──► sorties (HTML5 · NDI · Stream · SDI · ST 2110)
    ▲                                 ▲
    │ Data canvas                     │ conducteur, TAKE / CONTINUE / OUT, API, MOS, surfaces de contrôle
    │                                 │
 Données (sources partagées, sources du projet, modération des réseaux sociaux)
```

- Le **Designer** compose les modèles : calques, widgets, animation sur une timeline, logique entre valeurs, câblage des données.
- L'**Opérateur** joue les modèles publiés sur une chaîne : conducteur, zones d'écran, take, continue, out, mise à jour à chaud.
- Les **Données** alimentent les modèles : API JSON, CSV, Google Sheets, RSS, XML, valeurs poussées par l'automation, et les messages validés des réseaux sociaux.
- La **Diffusion** règle les chaînes, leurs formats et les destinations du Core qu'elles alimentent, ainsi que les sources du Core en entrée.
- L'**Automatisation** journalise l'antenne et regroupe les postes de production et les clés d'API.

### 1.2 Les pages

| Menu | Page | Rôle |
| --- | --- | --- |
| **Projets** | accueil | les émissions, leurs dossiers, les exemples, l'import et l'export |
| **Widget Builder** | galerie des widgets | les widgets construits (partagés et ceux de chaque projet), leur création et leur éditeur |
| **Ressources** | médias partagés | images, vidéos, sons et polices communs à tous les projets |
| **Données** | sources partagées | connecteurs de données et connexions aux réseaux sociaux |
| **Diffusion** | Sorties · Entrées · Caméras | chaînes, formats, destinations du Core et HTML5 ; sources du Core ; caméras suivies : image, pilotage VISCA, tracking, masque |
| **Automatisation** | Journal d'antenne · Postes · Clés d'API · API | as-run, postes de production, automation |

Les réglages de Graphics (sorties publiques, contrôle OSC / TCP) sont dans **Strata Core › Applications › Graphics** ; le projet des conducteurs, sur la ligne de Graphics dans **Strata Core › Rédaction › Connecteurs**.

Un projet s'ouvre dans son propre onglet du navigateur et a ses pages : **Designer**, **Opérateur**, **Social**, **Données**, **Ressources** et **Paramètres**.

### 1.3 Les droits

Les comptes et les groupes sont ceux de Strata Core ; les droits de Graphics se donnent aux groupes dans **Strata Core › Applications › Graphics › Droits**.

Chaque droit se donne seul : aucun n'en contient un autre (qui modifie les modèles ne pilote pas l'antenne pour autant). Un administrateur du Core les a tous.

| Groupe | Droit | Peut |
| --- | --- | --- |
| Accès | `graphics.access` | ouvrir Graphics, consulter les projets et les moniteurs programme (les autres droits n'ont pas d'effet sans lui) |
| Antenne | `graphics.operate` | lancer, continuer, retirer, annuler ; prendre la main et les zones ; simuler |
| | `graphics.load` | charger un projet sur une chaîne, ou l'en retirer |
| | `graphics.schedule` | programmer, suspendre et retirer un lancement |
| | `graphics.asrun` | lire et exporter le journal d'antenne |
| Conducteur | `graphics.rundown` | le conducteur, ses textes et ses playlists ; envoyer une valeur à une source |
| | `graphics.upload` | ajouter des médias et les ranger |
| | `graphics.render` | exporter un modèle en vidéo |
| | `graphics.social` | modérer les messages des réseaux sociaux |
| | `graphics.social.rules` | les comptes suivis par le projet, les règles, les hashtags et l'ordre de passage |
| Habillage | `graphics.design` | les modèles et les réglages d'un projet (zones, formats, couleurs, logique, widgets, médias retirés) |
| | `graphics.publish` | publier dans l'Opérateur, restaurer une version |
| | `graphics.projects` | créer, dupliquer, importer et ranger des projets |
| | `graphics.projects.delete` | supprimer des projets |
| | `graphics.export` | exporter un projet |
| | `graphics.shared` | les éléments communs à tous les projets : médias, polices, palettes, logiques, widgets, modèles |
| | `graphics.data` | créer et modifier les sources de données |
| | `graphics.social.accounts` | les connexions aux réseaux sociaux |
| Réglages | `graphics.cameras` | les caméras suivies et leur incrustation |
| | `graphics.keys` | les clés d'API |
| | `graphics.admin` | chaînes, sorties, surfaces de contrôle et autres réglages |

Les projets visibles et les postes de production limitent toujours où ces droits s'exercent. Le détail par route est dans l'API (`/api/openapi.json`) ; la liste, dans `crates/cg-server/src/rights.rs`, suit `strata-app.toml`.

La langue et le thème viennent du compte du Core.

---

## 2. Installation

Dans **Strata Core › Bibliothèque**, installez **Strata Graphics** (release GitHub ou archive `graphics-<version>-linux-x86_64.tar.gz`). Le Core le lance, le relaie (port 8103), le met à jour et le surveille ; aucune commande n'est à taper sur le serveur.

Les images partent par MXL vers les destinations du Core : le Core doit avoir MXL. Les entrées viennent des sources du Core, en MXL aussi.

---

## 3. Premiers pas

1. Ouvrez **Graphics** depuis Strata Core.
2. Une chaîne **`main`** (1080p50) est créée. Sa page HTML5 est servie par le Core, sans connexion : `<adresse de Graphics dans le Core>/output/main`.
3. Dans **Projets › Exemples**, créez un projet à partir d'un des **21 exemples** : journal télévisé, info continue, football, soirée électorale, météo, bourse, talk-show, e-sport, grand prix, tennis, podcast, festival, documentaire, keynote, cérémonie, jeu télévisé, basket, cyclisme, matinale, live shopping, réseaux sociaux. Chacun est complet : modèles, conducteur, sources de données.
4. Ouvrez le projet dans le **Designer** pour voir comment il est fait, puis dans l'**Opérateur** pour le jouer sur la chaîne.
5. Dans le Core, *Réglages › Graphics › Flux*, donnez une sortie (SDI, paire 2110, NDI, flux) à la chaîne (une image par canal : la chaîne, ou « chaîne · format »). Elle apparaît dans **Diffusion › Sorties**, où se règle sa key.

---

## 4. Projets et ressources

### 4.1 Projets

Un **projet** correspond à une émission : ses modèles, ses zones d'écran, son conducteur, ses sources de données et ses médias.

- **Cartes** : nom, description, format d'origine, nombre de modèles, aperçu du premier modèle, chaînes qui le jouent (badge *À l'antenne*), accès direct au Designer et à l'Opérateur. Un projet s'ouvre dans un nouvel onglet.
- **Dossiers** : colonne de gauche (créer, renommer, supprimer) ; glisser une carte sur un dossier. Recherche, tri par date, nom ou nombre de modèles.
- **Actions groupées** : *Sélectionner* (ou la case d'une carte, `Maj`+clic, `Ctrl+A`) puis supprimer, déplacer dans un dossier ou en créer un.
- **Créer, dupliquer, importer, exporter** (`.strata.json`), **Exemples**, et le menu *…* de chaque carte.
- **Paramètres du projet** : nom, description, format d'origine, langue des textes à l'antenne.

Toutes les pages d'un projet se mettent à jour en temps réel pour tous les utilisateurs.

### 4.2 Ressources

![Ressources partagées](docs/screenshots/assets.png)

Deux bibliothèques : les **ressources partagées** (menu *Ressources*, `/assets/<fichier>`) et les **ressources du projet** (`/assets/projects/<id>/<fichier>`). Images, vidéos, sons et **polices** (communes à tous les projets) s'importent par le bouton *Importer* ou par glisser-déposer, jusqu'à 2 Go par fichier. Filtre par type, recherche, tri, copie de l'adresse, téléchargement, suppression. Le sélecteur d'image du Designer propose les deux bibliothèques.

---

## 5. Designer

![Designer : un modèle, sa scène, son panneau et sa timeline](docs/screenshots/designer.png)

### 5.1 L'espace de travail

- **À gauche** : le bloc *Projet* (nom, format, historique des versions, publication de tout le projet) et la liste des **modèles** (vignette, zone, dupliquer, supprimer, renommer par un clic sur le nom). Sans modèle sélectionné, la scène montre toutes les zones et tous les modèles du projet.
- **Au centre** : la **scène** (règles, repères tirés depuis les règles, zones de sécurité, zones d'écran, fond studio, transparent ou noir), les boutons **Logique**, **Données** et **Affichage** de la barre d'outils, et le format édité (*Principal 16:9*, et les formats ajoutés avec *+*).
- **À droite** : l'inspecteur du modèle (durée, zone, publication) ou du calque sélectionné.
- **En bas** : la **timeline** sur toute la largeur. La colonne *Calques* liste les calques (groupes, renommer, dupliquer, masquer, verrouiller, glisser-déposer), les boutons d'insertion sont au-dessus (rectangle, ellipse, polygone, trait, texte, image, étiquette, et **+** pour les widgets).

Les panneaux se redimensionnent en tirant leurs bords (double-clic : taille par défaut). Les choix d'affichage de chaque utilisateur sont gardés sur le serveur.

### 5.2 Calques et widgets

Chaque widget est rendu à l'identique en HTML5 et par le moteur Rust, s'anime (position, opacité, cadrage…) et peut lire des données.

| Famille | Widgets |
| --- | --- |
| **Formes** | rectangle, polygone, ellipse, trait, plume (tracé libre), dégradés, contour, rayon, masque de groupe |
| **Texte** | une ligne, paragraphe, styles par mot (gras, couleur…), comportement quand le texte est trop long (ajuster, points de suspension, couper) |
| **Image et vidéo** | image (et séquences GIF / APNG), vidéo depuis les ressources ou depuis une **entrée en direct**, animation Lottie |
| **Temps** | horloge (chiffres ou cadran, villes, langues), temps (chronomètre, compte à rebours, lancement à l'envoi, à la main ou à une heure) |
| **Données** | tableau (classements, résultats, couleurs par ligne), machine à écrire, compteur animé, barre de progression, graphique (barres, lignes, aires, camembert), carte, QR code, tableau des scores |
| **Réseaux sociaux** | mur social (cartes des messages validés), badge social (plateforme ou avatar), bandeau et textes alimentés par la modération |
| **Web** | page web (URL ou HTML, relais par le serveur pour les sites qui refusent l'intégration ; sortie HTML5 seulement) |

### 5.3 Le panneau d'un widget

- **Source** (widgets qui lisent la modération des réseaux sociaux) : *Par la main* ou *Modération du projet*, avec la lecture choisie.
- **Contenu** : ce que le calque affiche. Chaque ligne a un bouton radio qui **expose** le réglage à l'opérateur : il devient une variable du modèle, remplie dans l'Opérateur.
- **Centre de contrôle** (widgets qui bougent par eux-mêmes : tableau à pages, bandeau, générique, temps, compteur, graphique, carte…), en trois lignes : l'état (page, temps, compte à rebours), les actions (lire / pause, précédent / suivant, arrêt, recharger) et les réglages (durée, enchaînement). Les mêmes commandes se retrouvent dans l'Opérateur, sur la carte du graphique à l'antenne, avec leurs raccourcis.
- **Démarrage et enchaînement** : *Dès l'In*, *Continuer (F2)* ou sur un **déclencheur** nommé ; les pages d'un tableau ou les vues d'un graphique s'enchaînent minutées, sur Continuer ou sur un déclencheur.
- **Carte, Apparence, Mouvement, Effets, Propriétés** : typographie, couleurs, ombre, flou, transformation (position, taille, échelle, ancre, rotation, opacité). Chaque propriété a son bouton d'animation.

### 5.4 Animation et timeline

- Le bouton d'animation d'une propriété l'anime ; ensuite, toute modification à la tête de lecture crée ou met à jour une **keyframe**. Les keyframes se déplacent, se multi-sélectionnent (`Maj`), et chaque segment a son **easing** (linéaire, easy ease, bézier libre, back, elastic, bounce, hold) avec l'aperçu de la courbe.
- **Marqueurs** : un marqueur **In | Out** par modèle (le take s'y arrête, l'Out repart de là) et autant de **Pause** que voulu, reprises par l'opérateur (*Continuer*), après un délai, ou sur un déclencheur. La lecture dans le Designer se comporte comme à l'antenne.
- Déplacer le libellé d'un champ change sa valeur (`Maj` ×10, `Alt` ×0,1) ; les champs acceptent des expressions (`1920/2`) ; la molette ajuste les nombres.
- Raccourcis : `Espace` lecture, `Ctrl+Z` / `Ctrl+Maj+Z`, `Ctrl+D` dupliquer, `Suppr`, flèches pour déplacer, `,` / `.` image par image, `Maj` pour bloquer un axe en déplaçant.

### 5.5 Logique

![Canvas Logique](docs/screenshots/designer-logic.png)

Le bouton **Logique** ouvre un canvas de nœuds reliés : des entrées (propriété d'un calque, largeur mesurée d'un texte, champ de données, nombre), des opérations (calcul, limiter, **condition**) et des sorties qui fixent, ajoutent ou multiplient une propriété. Exemple : la largeur d'une plaque qui suit la longueur du nom plus une marge, avec un minimum ; ou l'opacité d'une flèche selon le signe d'une variation. Les valeurs s'affichent en direct ; le graphe est évalué à l'identique par le rendu HTML5 et par le moteur Rust.

### 5.6 Données

![Canvas Données](docs/screenshots/designer-data.png)

Le bouton **Données** ouvre le canvas qui relie les sources aux calques :

- **Sources** du projet et sources partagées, avec leur valeur en direct et le chemin de chaque champ.
- **Variables** : ce que l'opérateur remplit, ou ce qu'une source alimente (chemin simple comme `match.home.score`).
- **En chemin** : *Filtrer* (conditions, colonnes, lignes), *Trier*, *Transformer* (opérations sur les textes), nœuds posés librement avec leur résultat.
- **Jeu de données** : les lignes d'une liste, que le tableau, la courbe ou le mur social prennent par leur port *table*, et que l'opérateur fait défiler ligne par ligne.
- Chaque propriété d'un calque est un port : couleur par ligne, taille, position… Une propriété câblée est en lecture seule dans l'inspecteur, avec sa valeur.

### 5.7 Formats multiples

Un projet peut avoir plusieurs **formats** (16:9 d'antenne, 9:16 pour les réseaux…). Ajouter un format (bouton **+**) donne à chaque modèle une première mise en page : ancrages conservés, bandeaux étirés, tailles adaptées, animations gardées. On affine ensuite format par format ; les textes, les données et les nouveaux calques restent communs. Une chaîne peut avoir des **déclinaisons** dans ces formats : un seul TAKE joue partout.

### 5.8 Publication et travail à plusieurs

- Le Designer enregistre un **brouillon** en continu. **Publier** le met à l'antenne (révision v1, v2…), par modèle ou pour tout le projet, avec la liste des modèles à l'antenne à confirmer. L'historique du projet permet de revenir à une version.
- **Verrou d'édition** : un modèle ouvert par un designer est en lecture seule pour les autres, qui voient ses modifications en direct et peuvent *Reprendre la main*.
- **Import** : After Effects (Bodymovin / LottieFiles `.json`, `.zip`, `.lottie` ; `.aep` avec ses fichiers collectés ; `.mogrt`), Photoshop (`.psd`) et SVG, avec le choix des calques et l'aperçu de l'animation. Voir [`docs/AFTER_EFFECTS.md`](docs/AFTER_EFFECTS.md).

---

### 5.9 Widget Builder

Un **widget** est un graphique vivant qu'on pose ensuite dans les modèles : un dessin et ses animations, un panneau de contrôle pour l'Opérateur, de la logique et des données. L'onglet **Widget Builder** de la barre principale en est la galerie : les widgets partagés et ceux de chaque projet, avec leur description, leur catégorie, leurs contrôles, animations et sources, où ils servent et quand ils ont changé (recherche, filtre par projet et par catégorie, tri). Un nouveau widget part d'une page vierge à la taille choisie, ou de la copie d'un autre.

L'éditeur a cinq espaces :

| Espace | Ce qu'on y fait |
| --- | --- |
| **Graphisme** | le widget dessiné **à sa taille** (grille de 8 px aimantée), *Voir dans* 16:9 ou 9:16 pour le voir dans l'image avec les zones de sécurité ; ses variables ; les propriétés **réglables dans le modèle** ; ses **animations internes** au-dessus de la timeline |
| **Panneau** | le pupitre de l'Opérateur construit sur une **grille de 12 colonnes** : titre, bouton, rangée de boutons, nombre − / +, menu déroulant, interrupteur, curseur, champ, tableau ; chaque composant est visible en Preview, à l'antenne ou les deux, peut demander confirmation à l'antenne, et se relie à une variable ou à sa logique |
| **Logique** | ce que fait chaque composant : changer une variable, lancer un chrono, **jouer une animation**… |
| **Données** | des **sources** reliées aux variables (`home.score` → `score_1`) ; un modèle qui pose le widget peut lire une autre source de même forme |
| **Essayer** | le widget joué comme dans l'Opérateur : préparé en **Preview**, puis **pris à l'antenne** sur le **Programme**, sans chaîne de sortie |

- **Animations internes** : l'entrée et la sortie d'un widget sont celles de ses modèles ; ses animations à lui sont celles de sa vie (un score qui pulse, une période qui clignote). Chacune a ses keyframes et ce qui la lance : son arrivée à l'antenne, une variable qui change, augmente ou diminue, une boucle tant qu'une variable vérifie un test, ou sa logique (*Jouer une animation*).
- **Brouillon et versions** : le travail s'enregistre au fur et à mesure comme brouillon ; les modèles ne reçoivent le widget qu'à **Publier la version n**. Chaque publication garde la version (les 30 dernières), et une ancienne peut être reprise comme brouillon.
- Dans un modèle, le widget est un dossier : ses options s'y règlent, *Éditer le widget* rouvre le Builder ; à l'antenne il ne dépend plus de la bibliothèque.

## 6. Opérateur

![Opérateur : conducteur, aperçu, antenne](docs/screenshots/operator.png)

### 6.1 Quatre zones de travail

- **Playlists et conducteur** (à gauche) : les playlists du projet, les éléments du conducteur (modèle, données, zone), tally *CUE* / *À l'antenne*, mode **AUTO** (enchaînement minuté) et boucle, dupliquer, chronométrer, supprimer, glisser pour réordonner.
- **Aperçu** (au centre) : l'élément cué, dessiné comme à l'antenne, avec le centre de contrôle de ses widgets et, en dessous, son **contenu** (textes, valeurs saisies par-dessus les données) et ses **données** (source, ligne du jeu de données, lecture).
- **À l'antenne** (à droite) : la chaîne opérée, le moniteur programme (sortie HTML5 en un clic), et une **carte par graphique à l'antenne** avec OUT, ses commandes de widgets (page, lire / pause, suivant, enchaînement) et ses réglages exposés.
- **Barre du bas** : **NEXT / TAKE** (`F1`), **CONTINUE** (`F2`), **OUT** (`F3`), **ANNULER** (`Ctrl+Z`, avec l'historique des actions de la chaîne), **TOUT EFFACER** (`F12`), et `?` pour les raccourcis.

### 6.2 Zones d'écran

Chaque projet découpe l'écran en **zones** (*Bas d'écran*, *Ticker*, *Coin*, *Plein écran*…). Une zone n'affiche qu'un modèle à la fois ; prendre un modèle dans une zone occupée fait sortir le précédent (ou le remplace en mode *Cut*). Plusieurs zones sont à l'antenne en même temps, sur des couches différentes. La ligne des zones, sous le menu, montre leur occupation.

### 6.3 Chaîne et projet

Le menu de la chaîne range les sorties en *ce projet*, *libres* et *utilisées par un autre projet* ; en choisir une y charge le projet. *Aucune sortie* permet de préparer le conducteur et de voir l'aperçu sans antenne. L'Opérateur reste sur la **version publiée** : le brouillon du Designer ne le touche pas.

---

## 7. Données

![Données : sources partagées](docs/screenshots/data.png)

### 7.1 Sources

Les **sources partagées** (menu *Données*) servent à tous les projets ; chaque projet a aussi ses **sources propres** (page *Données* du projet).

| Type | Usage |
| --- | --- |
| **JSON API** | scores, météo, élections… en-têtes pour une clé d'API, relecture à intervalle régulier |
| **CSV / Google Sheets** | un lien de feuille partagée suffit |
| **RSS / Atom** | titres pour un bandeau |
| **XML** | flux sportifs |
| **Push** | la valeur est envoyée par `PUT /api/data/sources/{id}/value` (JSON, CSV ou XML) ou en déposant un fichier ; une clé d'API par source |
| **Modération** | créée par la page *Social* du projet : les messages validés, celui à l'antenne, le suivant, les comptes et les mots-dièse |

Chaque source est convertie en JSON et affichée en tableau ou en arbre ; un clic sur une valeur donne son chemin. Des **règles** par source corrigent les valeurs (remplacements, formats de nombre et de date).

### 7.2 Liaison aux modèles

Dans le Designer, le canvas *Données* relie une source à une variable (chemin simple) ou à un jeu de données (liste, filtres, tri). À l'antenne, le serveur remplit les champs liés et **met à jour le graphique dès que la source change**. Dans l'Opérateur, les champs liés sont en lecture seule avec leur valeur en direct, et l'opérateur peut les surcharger à la main.

Chemins : `match.home.score`, `items[0].title`, `items[-1]`, `items[*].title` (tous), `rows[{row}].name` (la ligne choisie par l'opérateur), `players[number={num}].name`, `items.length`.

---

## 8. Réseaux sociaux

Les messages des téléspectateurs (YouTube, Twitch, Facebook, Instagram, X, TikTok, WhatsApp, SMS) passent par quatre maillons, chacun à sa place :

```
 Connexion (page Données)  ──►  Modération du projet  ──►  source « Modération »  ──►  Data canvas  ──►  widgets  ──►  Opérateur
 lit la plateforme              filtre, pool, rotation      ce qui est validé             câblage           mur, carte…    TAKE / OUT
```

### 8.1 Connexions

![Une connexion et son test](docs/screenshots/data-connection.png)

Une **connexion** est partagée par tous les projets et se crée dans *Données › +* : chaîne ou vidéo YouTube (clé Data API), chaîne Twitch (sans clé), page ou publication Facebook et compte Instagram (jeton de page Meta), recherche X (jeton Bearer), TikTok Live (script passerelle), WhatsApp (Cloud API) et SMS (Twilio), ces trois derniers par **webhook**.

- Une connexion **ne lit sa plateforme que lorsqu'un projet la suit** ; sinon elle est *en veille* et ne consomme aucun quota d'API.
- **Tester** lit une seule fois et montre l'état de la connexion et ses cinq derniers messages.

### 8.2 Le projet : Connexions et Modération

![Modération : entrants et pool à diffuser](docs/screenshots/social-moderation.png)

La page **Social** d'un projet a quatre onglets :

- **Connexions** : toutes les connexions partagées en cartes, un interrupteur *suivie* par carte, la création d'une connexion sans quitter le projet.
- **Modération** :
  - **Entrants** : les messages qui arrivent, analysés par les règles (toxicité, mots interdits, liens, majuscules, longueur, émojis, doublons, données personnelles, comptes de confiance ou bloqués). Filtres par connexion, par type (questions, photos, liens, à vérifier), masquage des rejets automatiques et des doublons, recherche, gel de la liste. `A` valide, `R` rejette, `E` modifie, `S` étoile, flèches pour se déplacer.
  - **Pool à diffuser** : les messages validés, dans l'ordre où ils passent. **Rotation** (une carte toutes les N secondes), **ordre** (validation, étoilés d'abord, aléatoire), **sortie du pool** (à la main, après N passages ou après N minutes), **taille maximale**. Chaque carte montre ses passages, son dernier passage, qui l'a validée ; un message sorti peut être remis. Un message peut avoir **sa propre règle** de sortie à la place de celle du pool.
  - **Le message** sélectionné : texte modifié avant antenne, nom affiché (prénom et initiale, nom complet, anonyme), règle de sortie.
- **Règles** : les filtres automatiques et leur action (rejeter, à vérifier, corriger, masquer).
- **Mots-dièse** : comptage en direct des mots-dièse suivis (total, par minute, courbe, répartition par plateforme).

La modération **ne touche jamais à l'antenne** : elle écrit dans la source **« Modération »** du projet (`onAir`, `next`, `approved`, `count`, `hashtags`). L'opérateur met la carte, le mur ou le bandeau à l'antenne comme n'importe quel habillage.

### 8.3 Les widgets

![Mur social : sa source](docs/screenshots/social-wall-source.png)

Dans le Designer, la section **Source** du mur social, du bandeau, du badge social, et aussi du texte, de l'image, du compteur et de la courbe, propose *Par la main* ou *Modération du projet* avec la lecture voulue : messages validés, message à l'antenne (nom, texte, ville, plateforme, heure, avatar, photo), nombre de validés, mot-dièse (nom, total, par minute, courbe). Un clic crée le câblage dans le canvas *Données* : le mur et le bandeau reçoivent un **jeu de données** (Modération › validés → filtre, tri → jeu de données → port *table*), les autres une variable.

![Canvas Données : le mur nourri par un jeu de données](docs/screenshots/social-data-canvas.png)

---

## 9. Diffusion

### 9.1 Sorties

Une **chaîne** est un programme indépendant : son format vidéo, sa propre horloge de playout, ses graphiques à l'antenne. Chaque chaîne a son onglet sous le canvas, où elle se règle : *Programme* → *Formats* (l'image principale et d'autres proportions : 9:16, 1:1, 4:5…) → *Destinations*.

| Destination | Détail |
| --- | --- |
| **Core** | une destination de Strata Core (sortie SDI, paire ST 2110, NDI, flux SRT / RTMP / HLS / UDP), donnée à l'image dans le Core (`/strata/outputs`) : Graphics lui donne le fill, la key et le son de l'image, en MXL ; le Core l'envoie |
| **HTML5** | page `/output/<chaîne>[/<format>]` servie par le Core sans connexion, fond transparent, noir ou vert, pour OBS, vMix, un lecteur web ou un écran |

Quand aucun projet n'est chargé, la chaîne envoie une **mire** (ou du transparent). L'horloge des chaînes suit celle du serveur (grille TAI, PTP quand le Core est synchronisé).

**Fluidité.** Les images sont rendues d'avance, dans une file : l'**avance de rendu** (2 images par défaut) quand rien ne bouge à l'antenne, 100 ms quand quelque chose bouge (5 images en 50 i/s). Une image longue à rendre vide la file au lieu d'être perdue ; file vide, la sortie garde son image un instant de plus et la suite reprend sans rien sauter. Une commande part donc à l'antenne comme avant quand l'image est fixe, 60 ms plus tard (en 50 i/s) pendant qu'un défilant tourne. Un graphique préparé dans l'Opérateur est dessiné d'avance par le serveur : son Take ne coûte pas plus qu'une image ordinaire.

- **Vitesse calée** (Designer, *Défilement*) : la vitesse d'un défilant est ramenée au nombre entier de pixels par image de la chaîne le plus proche (le champ montre la vitesse réelle) ; le texte est aussi net à chaque image. Activée pour les nouveaux défilements.
- **Entrelacé** : *Anti-scintillement* (panneau du programme, activé par défaut) mélange chaque ligne avec ses voisines ; un détail d'une ligne ne clignote plus.
- **Mesures** (panneau du programme, et `health.frames` de `GET /api/v1/{chaîne}/status`) : temps de rendu et leur histogramme, images glissées, images d'avance, décalage d'écriture.
- **Mire de fluidité** (panneau du programme, `graphics.admin`) : posée sur les images de la chaîne, à l'antenne ; une barre avance d'un pas constant et chaque image porte son numéro (chiffres et carrés). Sur un enregistrement de la sortie, le numéro monte de 1 à chaque image.

### 9.2 Entrées

Les **entrées** alimentent le widget *Vidéo* : une source du Core (SDI, ST 2110, NDI, flux réseau, mire…), lue en MXL image par image (à l'instant de chaque image de la chaîne, quelques images derrière : le *lissage* de l'entrée) et mise à la taille de la chaîne. Les caméras suivies se règlent dans la page **Caméras** de Graphics (`graphics.cameras`) : l'image (une source du Core, choisie seulement dans le Core, *Flux › Gestion des flux*, `/strata/inputs` ; la page la montre, un lien vers sa ligne), le type de caméra et le pilotage de la tourelle (joystick, zoom, position de repos ; VISCA over IP, sinon les commandes web Sony avec les identifiants de la caméra, état de la connexion mesuré), le tracking (OpenTrackIO ou FreeD, retour en direct) et le **masque** : la découpe des personnes (aucune, auto, IA, plateau) est un réglage de la caméra, pour tous les projets qui la suivent. Dans le Designer, *Tous les modèles › Tracking* garde la caméra suivie et ce que font les calques derrière les personnes sans découpe.

---

## 10. Automatisation

### 10.1 Journal d'antenne

Chaque action à l'antenne est journalisée : quoi, qui, quand, sur quelle chaîne, avec quelles valeurs. Filtres par période, chaîne, action, acteur, et export CSV (`GET /api/asrun.csv`).

### 10.2 Postes et clés d'API

Les **postes de production** (ordinateurs d'opérateurs) et les **clés d'API** (`pcg_…`, chacune avec son niveau : Operator pour l'automation) se gèrent ici.

---

## 11. Intégrations et API

### 11.1 Rédaction (MOS)

Le **MOS device** (MOS 2.8) est Strata Core (*Strata Core › MOS*), pour Saga (Fonn Group), iNews, ENPS, Octopus… Graphics lui donne ses templates comme objets MOS ; les journalistes placent les habillages dans leurs sujets avec le plugin HTML5 `<adresse de Graphics>/mos/plugin?key=pcg_…` ; chaque conducteur reçu par le Core devient une playlist du projet. Mise en service : [`docs/MOS.md`](docs/MOS.md).

### 11.2 Post-production (Adobe Premiere Pro)

Le panneau Premiere Pro liste les projets et leurs modèles, règle la durée et les valeurs exposées, rend l'habillage au format et à la cadence de la séquence en QuickTime avec alpha, et le pose à la tête de lecture. Voir [`integrations/premiere/README.md`](integrations/premiere/README.md). La même fonction est disponible pour tout outil via `POST /api/render`.

### 11.3 Surfaces de contrôle

Chemins courts sous `/api/v1/{chaîne}/…` (POST, clé d'API `Authorization: Bearer pcg_…`), pour Bitfocus Buttons / Companion, Stream Deck, pupitres :

| Action | Chemin |
| --- | --- |
| take · cue | `take/{élément}` (valeurs en JSON ou en query) · `cue/{élément}` |
| NEXT | `next` (`?playlist=`) |
| continue · out · clear | `continue/{zone}` · `out[/{zone}]` · `clear/{zone}` |
| valeurs | `update/{zone}` · `value/{zone}/{clé}` |
| undo · trigger | `undo` · `trigger/{nom}` |
| widgets · lignes | `widget/{zone}/{widget}/{start\|pause\|toggle\|reset\|…}` · `row/{zone}/{next\|prev\|n}` |

Retours : `GET /api/v1/status` et le WebSocket `/api/v1/feedback?key=…`. Sans HTTP : **OSC** sur UDP 9000 (`/strata/main/take/2`) et **texte** sur TCP 9001 (`main take 2`), activés dans *Strata Core › Applications › Graphics*.

### 11.4 API REST et WebSocket

La page **Automatisation › API** documente toute l'API (OpenAPI), gère les clés et propose les actions à copier. Les routes principales :

| Méthode | Route | Rôle |
| --- | --- | --- |
| `GET` | `/api/auth/state` | qui est connecté (identité donnée par le Core) |
| `GET` `POST` `PUT` `DELETE` | `/api/projects[/{id}]` · `/export` · `/import` · `/api/examples/{id}` | projets, import, export, exemples |
| `PUT` `DELETE` `POST` | `/api/projects/{id}/templates/{tid}` · `/publish` · `/draft` · `/lock` | modèles, publication, brouillon, verrou |
| `GET` | `/api/projects/{id}/templates/{tid}/thumbnail.png` | rendu serveur d'un modèle |
| `PUT` | `/api/projects/{id}/rundown` · `/zones` | conducteur, zones |
| `GET` `PUT` | `/api/data/sources[/{id}]` · `/value` · `/rules` | sources de données, valeur poussée, règles |
| `GET` `PUT` `DELETE` `POST` | `/api/social/sources[/{id}]` · `/test` · `/messages` · `/api/social/hook/{id}` | connexions aux réseaux sociaux, test, webhooks |
| `GET` `PUT` `POST` | `/api/projects/{id}/social` · `/follow` · `/rules` · `/hashtags` · `/display` · `/{action}` | modération : connexions suivies, règles, mots-dièse, pool, actions (`approve`, `reject`, `next`, `retire`, `restore`, `rule`…) |
| `GET` `PUT` `POST` | `/api/channels` · `/{id}/state` · `/{id}/project` · `/{id}/command` · `/preview.png` | chaînes, état, chargement d'un projet, commandes de playout, rendu du programme |
| `GET` | `/api/outputs/status` · `/api/core/destinations` · `/api/core/sources` | état des sorties, destinations et sources du Core |
| `GET` | `/api/asrun` · `/api/asrun.csv` | journal d'antenne |
| `GET` `PUT` `DELETE` | `/api/media[/{nom}]` · `/api/projects/{id}/media[/{nom}]` | ressources |
| `WS` | `/ws` · `/ws?channel={id}` | évènements temps réel et commandes |

```bash
# <graphics> : l'adresse de Graphics dans Strata Core ; /api/v1/ passe le relais avec une clé d'API.
curl -X POST <graphics>/api/v1/main/take/lower-third -H "Authorization: Bearer pcg_…" \
  -H 'content-type: application/json' -d '{"name":"Ada Lovelace"}'
# actions : take | continue | takeOut | update | clear | trigger | widget | row — ciblées par "zone" (ou "layer")
```

---

## 12. Développement

Pré-requis : Rust stable, Node 22, Linux.

```bash
cd web && npm ci && npm run build && cd ..
cargo build --release -p strata-graphics
```

Le binaire `strata-graphics` est lancé par Strata Core avec les variables du contrat des plugins (`STRATA_APP_ID`, `STRATA_APP_PORT`, `STRATA_APP_BIND`, `STRATA_APP_DATA`, `STRATA_CORE_URL`, `STRATA_SERVER_NAME`, `STRATA_MXL_DOMAIN`) et reçoit l'identité des personnes par les en-têtes `X-Strata-*` du relais. Il écoute en local seulement.

| Fichier | Rôle |
| --- | --- |
| `strata-app.toml` | fiche du plugin lue par le Core : port, droits, chemins publics du relais (`/output/`…), réglages |
| `scripts/set-version.sh` | version d'une release dans Cargo, la fiche et le web |
| `scripts/release-manifest.mjs` | fiche et empreintes de la release |

### 12.1 Arborescence

```
crates/
  cg-core     modèle, keyframes et easing, widgets, logique, playout (sans I/O)
  cg-render   moteur de rendu logiciel (tiny-skia, texte vectoriel)
  cg-output   écriture MXL (fill, key, son), conversions v210
  cg-server   strata-graphics : REST, WebSocket, chaînes, projets, données, réseaux sociaux, contrat du Core, UI embarquée
vendor/       strata-mxl (copié du Core)
web/          React + TypeScript : pages, Designer, Opérateur, Social, sortie HTML5 ; @strata/ui (web/vendor)
docs/         architecture, After Effects, MOS
```

### 12.2 Tests

```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd web && npm run build && node scripts/i18n-check.mjs
```

---

## 13. Documentation complémentaire

| Document | Sujet |
| --- | --- |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | architecture du serveur, du moteur et de l'interface, choix techniques |
| [`docs/AFTER_EFFECTS.md`](docs/AFTER_EFFECTS.md) | import After Effects, Lottie, MOGRT |
| [`docs/MOS.md`](docs/MOS.md) | mise en service du MOS avec la rédaction |
| [`integrations/premiere/README.md`](integrations/premiere/README.md) | panneau Adobe Premiere Pro |
