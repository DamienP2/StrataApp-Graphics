//! The admin: channels and settings, production stations, API keys.

use std::time::Duration;

use serde_json::{json, Value};

use crate::common::*;

/// The channel list is in the settings: an admin adds, renames and removes
/// channels (the engine restarts with them; people go on).
#[test]
fn the_admin_creates_renames_and_deletes_channels() {
    let w = World::new();
    let system = w.admin.get_json("/api/system");
    let mut config = system["config"].clone();
    assert!(config.is_object(), "the admin sees the settings");
    assert_eq!(config["channels"].as_array().unwrap().len(), 1);
    assert!(
        w.designer.get_json("/api/system")["config"].is_null(),
        "only admins see the settings"
    );

    let mut studio = config["channels"][0].clone();
    studio["id"] = json!("studio-b");
    studio["name"] = json!("Studio B");
    // Sent to a destination of the Core (off: the Core is not there).
    studio["outputs"] = json!({
        "core": [{ "id": "core-1", "name": "SDI 1", "enabled": false,
                   "destination": "sdi:0/1", "key": true }],
        "html5": [{ "id": "html5-1", "name": "Web", "path": "studio-b/web", "background": "" }],
    });
    studio["projectId"] = Value::Null;
    config["channels"][0]["name"] = json!("Main studio");
    config["channels"].as_array_mut().unwrap().push(studio);
    config["name"] = json!("Newsroom");
    w.designer
        .put("/api/system/config", config.clone())
        .expect(403, "a designer changes the settings");
    w.admin
        .put("/api/system/config", config.clone())
        .expect(202, "save the settings");

    let channels = |c: &Client| -> Option<Vec<(String, String)>> {
        let r = c.try_request("GET", "/api/channels", None, &[])?;
        (r.status == 200).then(|| {
            r.json()
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    (
                        c["id"].as_str().unwrap().to_string(),
                        c["name"].as_str().unwrap().to_string(),
                    )
                })
                .collect()
        })
    };
    let after = eventually(Duration::from_secs(30), "the new channel", || {
        channels(&w.admin).filter(|l| l.len() == 2)
    });
    assert!(
        after.contains(&("main".into(), "Main studio".into())),
        "{after:?}"
    );
    assert!(
        after.contains(&("studio-b".into(), "Studio B".into())),
        "{after:?}"
    );
    // The other people go on, and see the channel too.
    assert_eq!(channels(&w.viewer).map(|l| l.len()), Some(2));
    assert_eq!(
        w.viewer.get_json("/api/auth/state")["serverName"],
        "Newsroom"
    );
    w.viewer
        .get("/api/channels/studio-b/state")
        .expect(200, "the new channel's state");

    let outputs = w.admin.get_json("/api/system")["config"]["channels"][1]["outputs"].clone();
    assert_eq!(outputs["core"][0]["destination"], "sdi:0/1", "{outputs}");
    assert_eq!(outputs["core"][0]["enabled"], false, "{outputs}");
    assert_eq!(outputs["html5"][0]["path"], "studio-b/web", "{outputs}");

    // Removed again.
    let mut config = w.admin.get_json("/api/system")["config"].clone();
    config["channels"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["id"] != "studio-b");
    w.admin
        .put("/api/system/config", config)
        .expect(202, "remove the channel");
    let after = eventually(Duration::from_secs(30), "the channel gone", || {
        channels(&w.admin).filter(|l| l.len() == 1)
    });
    assert_eq!(after[0].0, "main");
    w.admin
        .get("/api/channels/studio-b/state")
        .expect(404, "gone");
}

#[test]
fn production_stations_go_on_air_with_the_channels_of_their_rooms() {
    let w = World::new();
    // The Core says which station a browser is; Graphics keeps the channels of each room.
    assert!(w.admin.get_json("/api/station")["station"].is_null());
    let (_, gallery_st) = declare_station(&w.admin, "Gallery 1");
    assert_eq!(
        w.admin.get_json("/api/station")["station"]["name"],
        "Gallery 1"
    );
    assert_eq!(
        w.admin.get_json("/api/station")["station"]["rooms"],
        json!(["Gallery 1"])
    );
    // The rooms are in the settings the Core shows (Control rooms), with the channels to pick.
    let doc = w.admin.get_json("/strata/settings");
    let rooms = doc["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "rooms")
        .expect("a rooms section");
    assert_eq!(rooms["place"], "newsroom/rooms");
    let field = &rooms["cards"][0]["fields"][0];
    assert_eq!(field["type"], "sets");
    assert!(field["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o["value"] == "main" && o["kind"] == "graphics"));
    assert_eq!(field["value"][0]["name"], "Gallery 1");

    // The operator works on that computer: on air from there only.
    let gallery = w.operator.new_tab();
    gallery.set_cookie(STATION, &gallery_st);
    gallery
        .put(
            "/api/channels/main/project",
            json!({ "projectId": w.show.project }),
        )
        .expect(204, "load on air from the station");
    // The same person at their own desk: no going on air.
    w.operator
        .put("/api/channels/main/project", json!({ "projectId": null }))
        .expect(403, "the operator at their desk");
    // A station of another room: not this channel.
    at_station(&w.operator, "st-x|Truck|Truck", || {
        w.operator
            .put("/api/channels/main/project", json!({ "projectId": null }))
            .expect(403, "a station of another room");
    });
    assert_eq!(
        w.admin.get_json("/api/channels/main/state")["layers"],
        json!({}),
        "nothing changed on air"
    );

    // The room no longer has the channel: the gallery no longer drives it.
    w.admin
        .put(
            "/strata/settings",
            json!({ "values": { "rooms": [{ "name": "Gallery 1", "items": [] }] } }),
        )
        .expect(200, "the room without the channel");
    gallery
        .put("/api/channels/main/project", json!({ "projectId": null }))
        .expect(403, "no longer in a room of the station");
}

#[test]
fn api_keys_act_with_their_role() {
    let w = World::new();
    // Keys go on air from anywhere: only who has the right makes them, for anyone.
    for role in ["viewer", "operator", "designer"] {
        w.client(role)
            .post("/api/keys", json!({ "name": "Mine" }))
            .expect(403, "graphics.keys only");
    }
    let r = w.admin.post(
        "/api/keys",
        json!({ "name": "Stream Deck", "userId": w.id("operator") }),
    );
    r.expect(200, "a key for the operator");
    let secret = r.json()["secret"].as_str().unwrap().to_string();
    let kid = r.json()["key"]["id"].as_str().unwrap().to_string();
    assert!(secret.starts_with("pcg_"), "{secret}");
    assert!(secret.starts_with(r.json()["key"]["prefix"].as_str().unwrap()));
    assert_eq!(r.json()["key"]["role"], "operator", "operator by default");
    assert_eq!(r.json()["key"]["userId"], w.id("operator"));
    w.admin
        .post("/api/keys", json!({ "name": "   " }))
        .expect(400, "a key needs a name");
    w.admin
        .post("/api/keys", json!({ "name": "Chief", "role": "superuser" }))
        .expect(422, "an unknown role");
    // Who sees which keys.
    let mine = w.operator.get_json("/api/keys");
    assert_eq!(mine.as_array().unwrap().len(), 1);
    assert!(
        !mine.to_string().contains(&secret),
        "never the secret again"
    );
    assert!(w
        .designer
        .get_json("/api/keys")
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(w.admin.get_json("/api/keys").as_array().unwrap().len(), 1);
    assert!(
        !std::fs::read_to_string(w.server.data_dir().join("api_keys.json"))
            .unwrap()
            .contains(&secret)
    );

    // The key is an operator: rundown yes, design no, admin no.
    let deck = w.operator.with_key(&secret);
    deck.get("/api/projects").expect(200, "read with the key");
    deck.put(
        &format!("/api/projects/{}/rundown", w.show.project),
        w.admin
            .get_json(&format!("/api/projects/{}", w.show.project))["rundown"]
            .clone(),
    )
    .expect(204, "rundown with the key");
    deck.post("/api/projects", json!({ "name": "x" }))
        .expect(403, "the key creates no project");
    deck.get("/strata/settings")
        .expect(403, "the key is no admin");
    let rights = deck.get_json("/api/auth/state")["user"]["rights"].to_string();
    assert!(rights.contains("graphics.operate") && !rights.contains("graphics.design"));
    // An automation is not a person at a computer: it goes on air without a
    // production station (and in another site's page, `?key=` works).
    declare_station(&w.admin, "Gallery");
    w.admin
        .put(
            "/api/channels/main/project",
            json!({ "projectId": w.show.project }),
        )
        .expect(204, "load the show");
    let r = deck.post_empty(&format!("/api/channels/main/items/{}/take", w.show.item));
    r.expect(200, "a take from the Stream Deck");
    assert_eq!(on_air(&r.json()).len(), 1);
    let anon = w.server.anonymous();
    anon.set_origin(None);
    anon.get(&format!("/api/channels?key={secret}"))
        .expect(200, "key in the address");
    anon.get("/api/channels?key=pcg_wrong")
        .expect(401, "a wrong key");
    w.server
        .anonymous()
        .with_key("pcg_wrong")
        .get("/api/channels")
        .expect(401, "a wrong bearer key");
    // What the as-run log says: the key's name, not the person.
    let asrun = w.admin.get_json("/api/asrun");
    assert!(
        asrun.to_string().contains("Stream Deck"),
        "as-run names the key: {asrun}"
    );

    // A key's role is its own: a viewer key writes nothing, a designer key
    // designs, an admin key administers.
    let (vsecret, _) = w.key("Newsroom", "viewer", "viewer");
    let newsroom = w.viewer.with_key(&vsecret);
    newsroom
        .get("/api/projects")
        .expect(200, "a viewer key reads");
    newsroom
        .put(
            &format!("/api/projects/{}/rundown", w.show.project),
            json!([]),
        )
        .expect(403, "a viewer's key writes nothing");
    let (dsecret, _) = w.key("CI", "designer", "designer");
    w.designer
        .with_key(&dsecret)
        .post("/api/projects", json!({ "name": "From CI" }))
        .expect(200, "a designer key creates a project");
    let (asecret, _) = w.key("Provisioning", "admin", "admin");
    w.admin
        .with_key(&asecret)
        .get("/strata/settings")
        .expect(200, "an admin key");

    // Deleted: the key stops working.
    w.designer
        .delete(&format!("/api/keys/{kid}"))
        .expect(403, "another's key");
    w.operator
        .delete(&format!("/api/keys/{kid}"))
        .expect(204, "own key");
    deck.get("/api/projects").expect(401, "deleted key");
    w.operator
        .delete(&format!("/api/keys/{kid}"))
        .expect(404, "already deleted");

    // The API description is there for the tools.
    let spec = w.server.anonymous().get("/api/openapi.json");
    spec.expect(200, "openapi");
    assert!(spec.json()["openapi"].as_str().unwrap().starts_with("3."));
    assert!(spec.json()["paths"].as_object().unwrap().len() > 10);
}
