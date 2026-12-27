//! Les droits un par un : chacun suffit à ses gestes (avec l'accès), et tous
//! les autres réunis n'y suffisent pas.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::common::*;

type Call = fn(&World, &Client) -> Resp;

struct Gesture {
    right: &'static str,
    route: &'static str,
    /// Répondre autre chose que 403 suffit (le geste demande une caméra,
    /// une connexion ou Internet, absents ici).
    passes: bool,
    call: Call,
}

fn g(right: &'static str, route: &'static str, call: Call) -> Gesture {
    Gesture {
        right,
        route,
        passes: false,
        call,
    }
}

fn p(right: &'static str, route: &'static str, call: Call) -> Gesture {
    Gesture {
        passes: true,
        ..g(right, route, call)
    }
}

fn person(w: &World, rights: &[&str]) -> Client {
    let id = w.unique("u-");
    w.server.relay(Person::new(&id, &id, &id, rights))
}

/// L'accès et ces droits.
fn only(w: &World, rights: &[&str]) -> Client {
    person(w, &[&["graphics.access"], rights].concat())
}

/// Tous les droits sauf ceux-ci.
fn without(w: &World, gone: &[&str]) -> Client {
    let l: Vec<&str> = RIGHTS
        .iter()
        .copied()
        .filter(|r| !gone.contains(r))
        .collect();
    person(w, &l)
}

fn at(w: &World, rest: &str) -> String {
    format!("/api/projects/{}{rest}", w.show.project)
}

fn tpl(w: &World) -> Value {
    content_template(&w.show.template, "Lower third", &w.show.zone)
}

const PNG: &[u8] = b"\x89PNG";

fn gestures() -> Vec<Gesture> {
    vec![
        // Antenne
        g("graphics.operate", "take", |w, c| {
            c.post_empty(&format!("/api/channels/main/items/{}/take", w.show.item))
        }),
        g("graphics.operate", "command", |_, c| {
            c.post("/api/channels/main/command", json!({ "action": "clear" }))
        }),
        g("graphics.operate", "/api/v1", |_, c| {
            c.post_empty("/api/v1/main/out")
        }),
        p("graphics.operate", "undo", |_, c| {
            c.post_empty("/api/channels/main/undo")
        }),
        g("graphics.operate", "zone lock", |w, c| {
            c.put(
                &format!("/api/channels/main/zones/{}/lock", w.show.zone),
                json!({}),
            )
        }),
        g("graphics.operate", "simulate", |w, c| {
            c.post(
                "/api/simulate",
                json!({ "channelId": null, "projectId": w.show.project }),
            )
        }),
        g("graphics.load", "load a project", |w, c| {
            c.put(
                "/api/channels/main/project",
                json!({ "projectId": w.show.project }),
            )
        }),
        g("graphics.schedule", "program a take", |w, c| {
            c.post(
                "/api/channels/main/schedule",
                json!({ "action": "out", "zone": w.show.zone,
                        "when": { "kind": "in", "secs": 3600 } }),
            )
        }),
        p("graphics.schedule", "change a programmed take", |_, c| {
            c.patch(
                "/api/channels/main/schedule/none",
                json!({ "enabled": false }),
            )
        }),
        p("graphics.schedule", "remove a programmed take", |_, c| {
            c.delete("/api/channels/main/schedule/none")
        }),
        g("graphics.asrun", "as-run", |_, c| c.get("/api/asrun")),
        g("graphics.asrun", "as-run CSV", |_, c| {
            c.get("/api/asrun.csv")
        }),
        // Conducteur
        g("graphics.rundown", "rundown", |w, c| {
            let r = w.admin.get_json(&at(w, ""))["rundown"].clone();
            c.put(&at(w, "/rundown"), r)
        }),
        g("graphics.rundown", "playlists", |w, c| {
            let l = w.admin.get_json(&at(w, ""))["playlists"].clone();
            c.put(&at(w, "/playlists"), l)
        }),
        g("graphics.upload", "project media", |w, c| {
            let path = at(w, &format!("/media/{}.png", w.unique("a")));
            c.raw("PUT", &path, PNG, "image/png")
        }),
        g("graphics.upload", "shared media", |w, c| {
            let path = format!("/api/media/{}.png", w.unique("a"));
            c.raw("PUT", &path, PNG, "image/png")
        }),
        g("graphics.upload", "media folders", |w, c| {
            c.put(&at(w, "/media-folders"), json!({}))
        }),
        p("graphics.upload", "library picture", |w, c| {
            c.post(&at(w, "/iconlib"), json!({ "set": "none", "name": "none" }))
        }),
        g("graphics.render", "clip values", |w, c| {
            c.post(
                "/api/render/values",
                json!({ "projectId": w.show.project, "templateId": w.show.template }),
            )
        }),
        g("graphics.social", "moderate", |w, c| {
            c.post(&at(w, "/social/next"), json!({}))
        }),
        g("graphics.social.rules", "followed accounts", |w, c| {
            c.put(&at(w, "/social/follow"), json!({ "sources": [] }))
        }),
        g("graphics.social.rules", "hashtags", |w, c| {
            c.put(&at(w, "/social/hashtags"), json!([]))
        }),
        // Habillage
        g("graphics.design", "template", |w, c| {
            c.put(&at(w, &format!("/templates/{}", w.show.template)), tpl(w))
        }),
        g("graphics.design", "project settings", |w, c| {
            c.put(
                &at(w, ""),
                json!({ "name": "Evening news", "width": 1920, "height": 1080,
                        "frameRate": { "num": 50, "den": 1 } }),
            )
        }),
        g("graphics.design", "project palette", |w, c| {
            c.put(&at(w, "/colors"), json!({ "colors": [] }))
        }),
        g(
            "graphics.design",
            "keep a template with its project",
            |w, c| {
                c.post(
                    "/api/template-library",
                    json!({ "project": w.show.project, "template": w.show.template }),
                )
            },
        ),
        p("graphics.design", "import into a project", |w, c| {
            c.post(
                &format!("/api/import/none/into/{}", w.show.project),
                json!({ "templates": [] }),
            )
        }),
        g("graphics.publish", "publish a template", |w, c| {
            c.post_empty(&at(w, &format!("/templates/{}/publish", w.show.template)))
        }),
        g("graphics.publish", "publish a project", |w, c| {
            c.post_empty(&at(w, "/publish"))
        }),
        p("graphics.publish", "restore a version", |w, c| {
            c.post_empty(&at(w, "/versions/none/restore"))
        }),
        g("graphics.projects", "create", |w, c| {
            c.post("/api/projects", json!({ "name": w.unique("Show ") }))
        }),
        g("graphics.projects", "duplicate", |w, c| {
            c.post(
                "/api/projects",
                json!({ "name": w.unique("Copy "), "from": w.show.project }),
            )
        }),
        g("graphics.projects", "from an example", |_, c| {
            c.post_empty("/api/examples/ex-01-journal-televise")
        }),
        g("graphics.projects", "import", |w, c| {
            c.post("/api/projects/import", w.admin.get_json(&at(w, "/export")))
        }),
        g("graphics.projects", "folders", |_, c| {
            c.put("/api/folders", json!({ "folders": [], "assign": {} }))
        }),
        g("graphics.projects.delete", "delete", |w, c| {
            let id = create_project(&w.admin, &w.unique("Old "));
            c.delete(&format!("/api/projects/{id}"))
        }),
        g("graphics.export", "export", |w, c| c.get(&at(w, "/export"))),
        g("graphics.shared", "palettes", |_, c| {
            c.put("/api/colors", json!([]))
        }),
        g("graphics.shared", "logic flows", |_, c| {
            c.put("/api/logic-flows", json!([]))
        }),
        p("graphics.shared", "font", |_, c| {
            c.delete("/api/fonts/none.ttf")
        }),
        p("graphics.shared", "shared media removed", |_, c| {
            c.delete("/api/media/none.png")
        }),
        g("graphics.shared", "a template for every project", |w, c| {
            c.post(
                "/api/template-library",
                json!({ "project": w.show.project, "template": w.show.template, "shared": true }),
            )
        }),
        g("graphics.shared", "shared widgets", |_, c| {
            c.post_empty("/api/widgets/host")
        }),
        g("graphics.data", "data source", |w, c| {
            c.post(
                "/api/data/sources",
                json!({ "id": "", "name": w.unique("Feed "), "type": "push" }),
            )
        }),
        g("graphics.data", "try a data source", |_, c| {
            c.post(
                "/api/data/test",
                json!({ "id": "t", "name": "Try", "type": "push" }),
            )
        }),
        p("graphics.social.accounts", "connection", |_, c| {
            c.delete("/api/social/sources/none")
        }),
        // Réglages
        g("graphics.cameras", "cameras found", |_, c| {
            c.get("/api/tracking/discover")
        }),
        g("graphics.cameras", "their pictures", |_, c| {
            c.get("/strata/inputs")
        }),
        p("graphics.cameras", "cut", |_, c| {
            c.put("/api/inputs/none/cut", json!({}))
        }),
        p("graphics.cameras", "head", |_, c| {
            c.get("/api/inputs/none/head")
        }),
        g("graphics.keys", "API key", |w, c| {
            c.post("/api/keys", json!({ "name": w.unique("Deck ") }))
        }),
        g("graphics.admin", "settings", |_, c| {
            c.get("/strata/settings")
        }),
        p("graphics.admin", "test pattern", |_, c| {
            c.post("/api/channels/none/test-pattern", json!({ "on": false }))
        }),
    ]
}

#[test]
fn each_right_opens_its_gestures_and_no_other_does() {
    let w = World::new();
    let (_, secret) = declare_station(&w.admin, "Gallery");
    w.admin
        .put(
            "/api/channels/main/project",
            json!({ "projectId": w.show.project }),
        )
        .expect(204, "load the show");
    let free = || {
        w.admin
            .delete(&format!("/api/channels/main/zones/{}/lock", w.show.zone))
            .expect(204, "free the zone");
    };
    let mut wrong = Vec::new();
    let l = gestures();
    for x in &l {
        let (no, yes) = (without(&w, &[x.right]), only(&w, &[x.right]));
        for c in [&no, &yes] {
            c.set_cookie(STATION, &secret);
        }
        free();
        let r = (x.call)(&w, &no);
        if r.status != 403 {
            wrong.push(format!(
                "{} ({}): {} without it",
                x.route, x.right, r.status
            ));
        }
        free();
        let r = (x.call)(&w, &yes);
        let ok = if x.passes {
            !matches!(r.status, 401 | 403 | 405)
        } else {
            r.is_success()
        };
        if !ok {
            wrong.push(format!(
                "{} ({}): {} {} with it",
                x.route,
                x.right,
                r.status,
                r.text()
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    // Tous y sont (l'accès : `identity`).
    let seen: BTreeSet<&str> = l.iter().map(|x| x.right).collect();
    let all: BTreeSet<&str> = RIGHTS[1..].iter().copied().collect();
    assert_eq!(seen, all);
}

/// Dessiner ne pilote pas l'antenne, régler le système ne dessine pas.
#[test]
fn the_old_roles_hold_no_other_right() {
    let w = World::new();
    let (_, secret) = declare_station(&w.admin, "Gallery");
    let (design, system) = (
        only(&w, &["graphics.design"]),
        only(&w, &["graphics.admin"]),
    );
    for c in [&design, &system] {
        c.set_cookie(STATION, &secret);
        c.post("/api/channels/main/command", json!({ "action": "clear" }))
            .expect(403, "on air");
        c.put("/api/channels/main/project", json!({ "projectId": null }))
            .expect(403, "load");
        c.put(&at(&w, "/rundown"), json!([])).expect(403, "rundown");
        c.post_empty(&at(&w, "/publish")).expect(403, "publish");
    }
    system
        .put(&at(&w, &format!("/templates/{}", w.show.template)), tpl(&w))
        .expect(403, "a template");
    // Enregistrer et publier d'un coup : les deux droits.
    let path = at(&w, &format!("/templates/{}?publish=true", w.show.template));
    design
        .put(&path, tpl(&w))
        .expect(403, "saved and published at once");
    only(&w, &["graphics.design", "graphics.publish"])
        .put(&path, tpl(&w))
        .expect(204, "both rights");
    // Sans l'accès, aucun autre droit n'ouvre Graphics.
    without(&w, &["graphics.access"])
        .get("/api/projects")
        .expect(401, "no access");
}

/// La valeur d'une source : qui tient les textes, ou qui gère les sources.
#[test]
fn a_value_is_sent_by_the_rundown_or_the_data_right() {
    let w = World::new();
    let r = w.admin.post(
        "/api/data/sources",
        json!({ "id": "", "name": "Scores", "type": "push", "format": "json" }),
    );
    r.expect(200, "a source");
    let url = format!(
        "/api/data/sources/{}/value",
        r.json()["id"].as_str().unwrap()
    );
    let send = |c: &Client| c.raw("PUT", &url, b"{\"home\": 1}", "application/json");
    send(&only(&w, &["graphics.rundown"])).expect(204, "rundown");
    send(&only(&w, &["graphics.data"])).expect(204, "data");
    send(&without(&w, &["graphics.rundown", "graphics.data"])).expect(403, "neither");
}

/// Un fichier commun déjà là n'est remplacé que par qui modifie les éléments
/// communs ; en ajouter un demande seulement d'ajouter des médias.
#[test]
fn a_shared_file_is_replaced_with_the_shared_right() {
    let w = World::new();
    let add = only(&w, &["graphics.upload"]);
    let send = |c: &Client| c.raw("PUT", "/api/media/logo.png", PNG, "image/png");
    send(&add).expect(200, "a new file");
    send(&add).expect(403, "replaced");
    send(&only(&w, &["graphics.upload", "graphics.shared"])).expect(200, "replaced");
}

/// La page envoie tous les réglages d'un coup : à chacun le droit de ce
/// qu'il change.
#[test]
fn the_whole_settings_ask_the_right_of_what_changes() {
    let w = World::new();
    let cameras = only(&w, &["graphics.cameras"]);
    let system = only(&w, &["graphics.admin"]);
    let read = |c: &Client| c.get_json("/api/system")["config"].clone();
    let camera = |name: &str| {
        json!({ "id": "cam-1", "name": name, "kind": "tracking", "port": 40100,
                "multicast": false,
                "visca": { "on": false, "address": "10.0.0.9", "user": "a", "password": "secret" } })
    };
    let save = |c: &Client, cfg: &Value| c.put("/api/system/config", cfg.clone());

    // Les caméras : leur droit, pas celui du système.
    let mut cfg = read(&cameras);
    cfg["inputs"] = json!([camera("Plateau")]);
    save(&system, &cfg).expect(403, "a camera without its right");
    save(&cameras, &cfg).expect(202, "a camera");
    // Renvoyés tels quels (mot de passe masqué) : rien ne change.
    let now = read(&cameras);
    assert!(!now.to_string().contains("secret"), "{now}");
    save(&system, &now).expect(202, "nothing changed");
    save(&cameras, &now).expect(202, "nothing changed");

    // Le reste : celui du système.
    let mut other = now.clone();
    other["control"]["oscPort"] = json!(9100);
    save(&cameras, &other).expect(403, "the control surfaces");
    let mut channel = read(&system);
    channel["channels"][0]["name"] = json!("Studio");
    save(&cameras, &channel).expect(403, "a channel");
    // Les deux à la fois : les deux droits.
    channel["inputs"][0]["name"] = json!("Grue");
    save(&cameras, &channel).expect(403, "both, one right");
    save(&system, &channel).expect(403, "both, one right");
    assert_eq!(read(&system)["inputs"][0]["name"], "Plateau");
    assert_eq!(
        read(&system)["channels"][0]["name"],
        now["channels"][0]["name"]
    );
    // Ni l'un ni l'autre : les réglages ne se lisent pas.
    let c = without(&w, &["graphics.admin", "graphics.cameras"]);
    assert!(c.get_json("/api/system")["config"].is_null());
    save(&c, &now).expect(403, "neither");
    // Une caméra retirée ; puis les surfaces de contrôle, qui relancent le moteur.
    other["inputs"] = json!([]);
    let mut gone = now.clone();
    gone["inputs"] = json!([]);
    save(&cameras, &gone).expect(202, "a camera removed");
    save(&system, &other).expect(202, "the control surfaces");
}

/// Une clé donne au plus l'antenne ; au-delà, pas plus que son auteur.
#[test]
fn a_key_gives_no_right_its_maker_does_not_have() {
    let w = World::new();
    let keys = only(&w, &["graphics.keys"]);
    let make = |c: &Client, role: &str| c.post("/api/keys", json!({ "name": role, "role": role }));
    for role in ["viewer", "operator"] {
        make(&keys, role).expect(200, role);
    }
    for role in ["designer", "admin"] {
        make(&keys, role).expect(403, role);
        make(&w.admin, role).expect(200, role);
    }
    // Il gère toutes les clés, celles des autres comprises.
    let l = keys.get_json("/api/keys");
    assert_eq!(l.as_array().unwrap().len(), 4, "{l}");
    let id = l[3]["id"].as_str().unwrap();
    keys.delete(&format!("/api/keys/{id}"))
        .expect(204, "revoke");
}
