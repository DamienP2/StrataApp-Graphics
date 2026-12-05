# Connecter un système de rédaction (MOS)

Le **MOS device** (MOS 2.8.5) est **Strata Core**. Il fonctionne avec Saga (Fonn Group), iNews, ENPS, Octopus, Dina, etc. Graphics lui fournit :

- ses **templates comme objets MOS** (la liste que la rédaction reçoit) ;
- le **plugin HTML5** avec lequel les journalistes placent les habillages dans leurs sujets.

Chaque conducteur (running order) reçu par le Core devient une **playlist** du projet, avec un élément par habillage, dans l'ordre des sujets. L'opérateur les joue depuis la page Opérateur, avec les boutons Take / Out des lignes ou par l'automation.

## 1. Côté Strata

1. **Strata Core › MOS** (admins du Core) :
   - activer le MOS ;
   - **MOS ID** : l'identifiant à déclarer dans la rédaction ;
   - **Ports** : 10540 (bas : objets, profils 0-1) et 10541 (haut : conducteurs, profil 2) par défaut ;
   - **Adresse du système de rédaction** : où le Core renvoie l'état des éléments (voir plus bas).
2. **Projet** des conducteurs : *Strata Core › Applications › Graphics*, section *MOS*. En mode *Automatique*, c'est le projet des habillages, sinon le premier projet.
3. **Clé d'API** : dans Graphics, **Automatisation › Clés d'API**, créer une clé `saga-plugin` de rôle **Operator**.
4. Le pare-feu du serveur doit autoriser les ports MOS du Core et l'adresse de Graphics dans Strata Core depuis le réseau de la rédaction.

## 2. Côté Saga (Fonn Group)

À faire par l'administrateur Saga (les intitulés varient selon la version) :

1. **Déclarer le MOS device** :
   - le MOS ID réglé dans le Core ;
   - adresse IP du serveur Strata ;
   - ports bas / haut (10540 / 10541 par défaut) ;
   - profils 0, 1 et 2 ;
   - encodage UCS-2 (UTF-16), standard MOS.
2. **Déclarer le plugin HTML5** de ce MOS device :
   ```
   <adresse de Graphics dans Strata Core>/mos/plugin?key=pcg_…
   ```
   La clé est celle du compte `saga-plugin`. Le plugin communique avec Saga par `postMessage` (`<ncsItem>`, MOS 2.8.5) et accepte aussi le **glisser-déposer** de l'élément dans le texte du sujet.
3. Activer l'envoi des conducteurs (MOS « running order ») vers ce device pour les émissions concernées.

## 3. Utilisation

**Journaliste**, dans le sujet, ouvre le plugin Strata :
- choisit le template et remplit les champs ; l'aperçu se met à jour en direct ;
- clique sur **Ajouter au sujet**, ou glisse l'élément dans le texte.

Rouvrir un élément existant recharge ses valeurs, et le bouton devient **Mettre à jour l'élément**.

**Opérateur** :
- la playlist du conducteur apparaît dans la page Opérateur (onglet au nom du conducteur), et se met à jour à chaque modification dans Saga ;
- les éléments suivent l'ordre des sujets ;
- les autres éléments MOS (vidéo, prompteur…) sont ignorés ;
- un conducteur supprimé dans la rédaction quitte le projet.
- le sujet à l'antenne dans la rédaction est marqué « À l'antenne » dans la playlist, qui le garde visible.

**Régies** (Strata Newsroom) : Graphics déclare ses canaux au Core (`[mos] kind = "cg"`, `channels = "/strata/mos/channels"`). Le conducteur d'une régie va au projet chargé sur un des canaux Graphics de cette régie ; sans régie, au projet habituel.

**Test d'un habillage** depuis la rédaction : la page `/embed/preview` joue l'entrée ou la sortie sur `postMessage({ type: 'pcg-play', projectId, templateId, data, action: 'in' | 'out' })` et répond `{ type: 'pcg-state', phase }` (`in`, `on`, `out`, `off`).

## Format des éléments

Créés par le plugin (`mosExternalMetadata`, schéma `https://stratagraphics.io/mos/v1`) :

```xml
<mosPayload>
  <strata project="demo" template="lower-third" zone="lower-third">
    <field key="name">Ada Lovelace</field>
    <field key="title">Mathématicienne</field>
  </strata>
</mosPayload>
```

Les objets MOS de Graphics ont pour `objID` `graphics:<projet>/<template>`.

## État renvoyé à la rédaction

Le Core envoie `roElementStat` (`element="ITEM"`, avec `roID`, `storyID`, `itemID`, `objID` et `itemChannel` de l'élément) pour le compte de Graphics :

| État | Quand |
| --- | --- |
| `READY` | Le conducteur est reçu et le template de l'habillage existe dans le projet. |
| `NOT READY` | Le template de l'habillage n'existe pas dans le projet. |
| `PLAY` | L'habillage passe à l'antenne (sur n'importe quel canal). |
| `STOP` | Il sort de l'antenne. |

Le Core garde le dernier état de chaque élément et le renvoie jusqu'à l'accusé de réception de la rédaction ; Graphics redit `READY` / `NOT READY` toutes les 5 minutes.

## Limites actuelles

- **Profils 3 à 7 non pris en charge.** Pas de contrôle de playout par la rédaction : le Take reste chez l'opérateur, ou passe par l'API (`POST /api/channels/{id}/items/{item}/take`).
- **Système de rédaction en cloud.** MOS est du TCP non chiffré, ouvert par la rédaction vers Strata : un système en cloud doit passer par un VPN ou par sa passerelle MOS installée sur site.
- **Validation sur une vraie Saga à faire.** La première mise en service doit être faite avec l'administrateur Saga.
