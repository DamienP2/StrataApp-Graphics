//! Who comes in: the person Strata Core says (its `X-Strata-*` headers),
//! their rights, what the Core asks Graphics
//! (`/strata/access`), and requests from other sites.

use serde_json::json;

use crate::common::*;

#[test]
fn the_core_says_who_comes_in() {
    let w = World::new();
    // Without the Core: nobody, nothing.
    let anon = w.server.anonymous();
    let st = anon.get_json("/api/auth/state");
    assert_eq!(st["needsSetup"], false, "{st}");
    assert!(st["user"].is_null(), "{st}");
    anon.get("/api/projects").expect(401, "anonymous");
    anon.post("/api/projects", json!({ "name": "x" }))
        .expect(401, "anonymous write");
    assert!(anon.whoami().is_none());

    // Through the Core: the person it says, with their rights.
    for role in ROLES {
        let st = w.client(role).get_json("/api/auth/state");
        assert_eq!(st["needsSetup"], false, "{st}");
        assert_eq!(st["user"]["id"], w.id(role), "{st}");
        assert_eq!(st["user"]["username"], role, "{st}");
        assert_eq!(st["user"]["displayName"], display_name(role), "{st}");
        assert_eq!(st["user"]["rights"], json!(Person::rights_of(role)), "{st}");
    }

    // Names come percent-encoded; language and theme are the Core's.
    let mut ann = Person::of_role("operator", "u-ann", "ann.levy", "Ann Lévy");
    ann.lang = "fr".into();
    ann.theme = "light".into();
    let st = w.server.relay(ann).get_json("/api/auth/state");
    assert_eq!(st["user"]["displayName"], "Ann Lévy", "{st}");
    assert_eq!(st["user"]["username"], "ann.levy", "{st}");
    assert_eq!(
        (st["user"]["lang"].clone(), st["user"]["theme"].clone()),
        (json!("fr"), json!("light"))
    );
    assert!(st["cockpit"].is_null());

    // An admin of the servers has every right, whatever the header says.
    let mut boss = Person::new("u-boss", "boss", "Boss", &[]);
    boss.core_admin = true;
    let boss = w.server.relay(boss);
    let rights = boss.get_json("/api/auth/state")["user"]["rights"].clone();
    assert_eq!(rights.as_array().unwrap().len(), RIGHTS.len(), "{rights}");
    boss.get("/strata/settings").expect(200, "a Core admin");
    assert!(boss.get_json("/api/system")["config"].is_object());

    // The Core gives its address.
    let r = w
        .viewer
        .try_request(
            "GET",
            "/api/auth/state",
            None,
            &[("X-Strata-Cockpit", "https://core.example/")],
        )
        .unwrap();
    assert_eq!(r.json()["cockpit"], "https://core.example/");
}

#[test]
fn strata_access_says_who_may_open_graphics() {
    let w = World::new();
    let access = |c: &Client| {
        let r = c.get("/strata/access");
        r.expect(200, "the Core asks");
        r.json()["access"].clone()
    };
    for role in ROLES {
        assert_eq!(access(w.client(role)), true, "{role}");
    }
    assert_eq!(access(&w.server.anonymous()), false, "nobody");
    let outsider = w
        .server
        .relay(Person::new("u-out", "out", "Out", &["other.app"]));
    assert_eq!(
        access(&outsider),
        false,
        "rights of another application only"
    );
    let nothing = w.server.relay(Person::new("u-none", "none", "None", &[]));
    assert_eq!(access(&nothing), false, "no right at all");

    // Without graphics.access: refused everywhere.
    for c in [&outsider, &nothing] {
        c.get("/api/projects").expect(401, "no access right");
        c.get("/api/channels").expect(401, "no access right");
        c.put(
            &format!("/api/projects/{}/rundown", w.show.project),
            json!([]),
        )
        .expect(401, "no access right");
        assert!(c.get_json("/api/auth/state")["user"].is_null());
    }
}

#[test]
fn the_mos_plugin_reads_with_its_key_only() {
    let w = World::new();
    let (secret, _) = w.key("saga-plugin", "operator", "operator");
    let anon = w.server.anonymous();
    // Through the relay: no identity, the key as Bearer or in the address.
    anon.get("/mos/_/api/mos/info").expect(401, "no key");
    anon.get("/mos/_/api/fonts")
        .expect(401, "no key, even for a public read");
    anon.with_key("pcg_wrong")
        .get("/mos/_/api/projects")
        .expect(401, "a wrong key");
    let plugin = anon.with_key(&secret);
    let info = plugin.get_json("/mos/_/api/mos/info");
    assert_eq!(info["schema"], "https://stratagraphics.io/mos/v1", "{info}");
    let list = plugin.get_json("/mos/_/api/projects");
    assert!(list.as_array().is_some_and(|l| !l.is_empty()), "{list}");
    plugin
        .get(&format!("/mos/_/api/projects/{}", w.show.project))
        .expect(200, "the project");
    anon.get(&format!("/mos/_/api/projects?key={secret}"))
        .expect(200, "the key in the address");
    // Nothing else.
    plugin
        .get("/mos/_/api/keys")
        .expect(404, "not for the plugin");
    plugin
        .put(
            &format!("/mos/_/api/projects/{}/rundown", w.show.project),
            json!([]),
        )
        .expect(404, "no writes");
    // The Core asks for the templates as MOS objects.
    let objects = anon.get_json("/strata/mos/objects");
    let first = &objects["objects"][0];
    assert!(
        first["objID"].as_str().unwrap().starts_with("graphics:"),
        "{objects}"
    );
    assert_eq!(
        first["mosExternalMetadata"][0]["mosSchema"],
        "https://stratagraphics.io/mos/v1"
    );
}

#[test]
fn rights_changed_in_the_core_apply_at_once() {
    let w = World::new();
    let op = &w.operator;
    op.post("/api/projects", json!({ "name": "Mine" }))
        .expect(403, "operators do not create projects");
    // Made a designer in the Core: the same browser gets the new rights.
    op.set_rights(Some(Person::rights_of("designer")));
    assert_eq!(
        op.get_json("/api/auth/state")["user"]["rights"],
        json!(Person::rights_of("designer"))
    );
    op.post("/api/projects", json!({ "name": "Mine" }))
        .expect(200, "a designer now");
    // A viewer: refused at once.
    op.set_rights(Some(Person::rights_of("viewer")));
    op.put(
        &format!("/api/projects/{}/rundown", w.show.project),
        json!([]),
    )
    .expect(403, "a viewer now");
    // An admin of Graphics.
    op.get("/strata/settings").expect(403, "not an admin yet");
    op.set_rights(Some(Person::rights_of("admin")));
    op.get("/strata/settings").expect(200, "graphics.admin");
    // No access any more.
    op.set_rights(Some(&[][..]));
    op.get("/api/projects").expect(401, "no right left");
    // The Core says rights changed: the live pages reconnect.
    w.server
        .anonymous()
        .post_empty("/strata/changed")
        .expect(204, "the Core's notice");
}

#[test]
fn pages_of_other_sites_cannot_act_for_a_person() {
    let w = World::new();
    let d = &w.designer;
    let count = |c: &Client| c.get_json("/api/projects").as_array().unwrap().len();
    let before = count(d);
    d.set_origin(Some("http://evil.example"));
    let r = d.post("/api/projects", json!({ "name": "Planted" }));
    r.expect(403, "a page of another site");
    assert!(r.text().contains("another site"), "{}", r.text());
    d.set_origin(Some("null"));
    d.post("/api/projects", json!({ "name": "Planted" }))
        .expect(403, "a sandboxed page");
    // Another port of the same machine is another site.
    d.set_origin(Some(&format!("http://{REMOTE_HOST}:1")));
    d.post("/api/projects", json!({ "name": "Planted" }))
        .expect(403, "another port");
    // The browser says so itself.
    d.set_origin(None);
    let r = d
        .try_request(
            "POST",
            "/api/projects/import",
            Some((b"{}", "application/json")),
            &[("Sec-Fetch-Site", "cross-site")],
        )
        .unwrap();
    r.expect(403, "Sec-Fetch-Site: cross-site");
    // Reading is not changing.
    d.set_origin(Some("http://evil.example"));
    d.get("/api/projects").expect(200, "a read");
    d.set_origin(Some(&format!("http://{REMOTE_HOST}:{}", w.server.port)));
    assert_eq!(count(d), before, "nothing was created");

    // The web app itself, and automation without a browser, pass.
    d.post("/api/projects", json!({ "name": "Real" }))
        .expect(200, "same site");
    let (key, _) = w.key("Script", "designer", "designer");
    let script = d.with_key(&key);
    script.set_origin(Some("http://evil.example"));
    script
        .post("/api/projects", json!({ "name": "By key" }))
        .expect(200, "an API key is not a cookie");
}
