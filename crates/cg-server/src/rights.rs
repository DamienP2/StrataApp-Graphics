//! Les droits de Graphics, un par geste, tels que la fiche les déclare
//! (`strata-app.toml`, `[[rights]]`). Aucun n'en contient un autre :
//! chaque route demande celui de son geste (`User::has`, `User::may`).
//! Le Core les donne tous à un administrateur.

/// Déclare chaque droit une fois : sa constante, et la liste `RIGHTS`
/// (nom de la constante, id).
macro_rules! rights {
    ($($(#[$doc:meta])* $name:ident = $id:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = $id;)*
        /// Tous les droits, dans l'ordre de la fiche.
        pub const RIGHTS: &[(&str, &str)] = &[$((stringify!($name), $id)),*];
    };
}

rights! {
    /// Ouvrir Graphics.
    ACCESS = "graphics.access";
    /// Lancer, continuer, retirer, annuler, tenir une zone.
    OPERATE = "graphics.operate";
    /// Changer le projet d'un canal.
    LOAD = "graphics.load";
    /// Programmer des passages.
    SCHEDULE = "graphics.schedule";
    /// Voir et exporter le journal d'antenne.
    ASRUN = "graphics.asrun";
    /// Modifier le conducteur, ses playlists et ses textes.
    RUNDOWN = "graphics.rundown";
    /// Ajouter des fichiers aux médias.
    UPLOAD = "graphics.upload";
    /// Exporter en vidéo.
    RENDER = "graphics.render";
    /// Modérer les messages des réseaux sociaux.
    SOCIAL = "graphics.social";
    /// Les règles de la modération et les comptes suivis.
    SOCIAL_RULES = "graphics.social.rules";
    /// Modifier les modèles et les réglages d'un projet.
    DESIGN = "graphics.design";
    /// Publier, restaurer une version.
    PUBLISH = "graphics.publish";
    /// Créer et importer des projets.
    PROJECTS = "graphics.projects";
    /// Supprimer des projets.
    PROJECTS_DELETE = "graphics.projects.delete";
    /// Exporter un projet.
    EXPORT = "graphics.export";
    /// Modifier ce qui est commun à tous les projets.
    SHARED = "graphics.shared";
    /// Les sources de données.
    DATA = "graphics.data";
    /// Les connexions aux réseaux sociaux.
    SOCIAL_ACCOUNTS = "graphics.social.accounts";
    /// Les caméras suivies et leur incrustation.
    CAMERAS = "graphics.cameras";
    /// Les clés d'API.
    KEYS = "graphics.keys";
    /// Régler le système (canaux, sorties, bibliothèques d'images…).
    ADMIN = "graphics.admin";
}

/// Tous les ids, pour un administrateur.
pub fn all() -> Vec<String> {
    RIGHTS.iter().map(|(_, id)| id.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// Les ids des `[[rights]]` de la fiche.
    fn declared() -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut inside = false;
        for l in include_str!("../../../strata-app.toml").lines() {
            let l = l.trim();
            if l.starts_with('[') {
                inside = l == "[[rights]]";
            } else if let Some(id) = l.strip_prefix("id = ").filter(|_| inside) {
                out.insert(id.trim_matches('"').to_string());
            }
        }
        out
    }

    /// Le code du serveur, sans ses tests ni ce fichier.
    fn code(dir: &Path, out: &mut String) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                code(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("rights.rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                out.push_str(text.split("#[cfg(test)]\nmod tests").next().unwrap());
            }
        }
    }

    #[test]
    fn the_rights_are_those_of_the_manifest() {
        let ids: BTreeSet<String> = all().into_iter().collect();
        assert_eq!(ids.len(), RIGHTS.len(), "un id deux fois");
        assert_eq!(ids, declared());
    }

    #[test]
    fn every_right_is_checked_somewhere() {
        let mut src = String::new();
        code(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut src);
        // Les niveaux des clés les citent sans rien vérifier.
        let (before, rest) = src.split_once("impl KeyRole").unwrap();
        let (_, after) = rest.split_once("\n}\n").unwrap();
        let src = [before, after].concat();
        let checked: BTreeSet<&str> = src
            .split("rights::")
            .skip(1)
            .map(|x| {
                x.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap()
            })
            .collect();
        for (name, id) in RIGHTS {
            assert!(checked.contains(name), "{id} n'est vérifié nulle part");
        }
        // Aucun id écrit à la main ailleurs.
        assert!(!src.contains("\"graphics."), "un droit hors de rights.rs");
    }
}
