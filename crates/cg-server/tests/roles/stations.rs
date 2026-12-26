//! The stations of the Core: preparing a channel and driving it are two
//! rights, and one station at a time drives it.

use serde_json::json;

use crate::common::*;

/// A browser of an operator on a station with these channels to drive and to prepare.
fn on(w: &World, id: &str, name: &str, outputs: &str, prep: &str) -> Client {
    let c = w.another("designer", &format!("u-{id}"), id, name);
    c.set_cookie(STATION, &format!("{id}|{name}||{outputs}|{prep}"));
    c
}

#[test]
fn preparing_a_channel_does_not_drive_it() {
    let w = World::new();
    let (pid, item) = (&w.show.project, &w.show.item);
    let prep = on(&w, "st-prep", "Poste prépa", "", "main");
    let st = prep.get_json("/api/station");
    assert_eq!(st["channels"], json!([]));
    assert_eq!(st["prep"], json!(["main"]));
    // The content of the channel, and what belongs to none.
    prep.put("/api/channels/main/project", json!({ "projectId": pid }))
        .expect(204, "load a project");
    prep.put("/api/folders", json!({ "folders": ["A"], "assign": {} }))
        .expect_ok("the folders");
    // Not on air: a simulation.
    prep.post_empty(&format!("/api/channels/main/items/{item}/take"))
        .expect(403, "a take");
    prep.post_empty("/api/channels/main/hand")
        .expect(403, "the hand");
    let r = prep.post(
        "/api/simulate",
        json!({ "channelId": "main", "projectId": pid }),
    );
    assert_eq!(r.json()["simulation"], true);
    // Something on air: a project loaded would take it off.
    let air = on(&w, "st-air", "Poste antenne", "main", "main");
    air.post_empty(&format!("/api/channels/main/items/{item}/take"))
        .expect(200, "on air");
    prep.put("/api/channels/main/project", json!({ "projectId": null }))
        .expect(403, "off air");
    air.put("/api/channels/main/project", json!({ "projectId": null }))
        .expect(204, "unloaded by the station that drives");
}

#[test]
fn driving_a_channel_does_not_change_its_content() {
    let w = World::new();
    let (pid, item, zone) = (&w.show.project, &w.show.item, &w.show.zone);
    w.admin.set_cookie(STATION, "st-0|Régie||*|*");
    w.admin
        .put("/api/channels/main/project", json!({ "projectId": pid }))
        .expect(204, "load");
    let air = on(&w, "st-air", "Poste antenne", "main", "");
    assert_eq!(air.get_json("/api/auth/state")["prepares"], false);
    // The values typed go with the take.
    air.post(
        &format!("/api/channels/main/items/{item}/take"),
        json!({ "data": { "name": "Typed" } }),
    )
    .expect(200, "a take");
    air.post_empty(&format!("/api/channels/main/items/{item}/out"))
        .expect(200, "out");
    for (method, path, body) in [
        (
            "PUT",
            "/api/channels/main/project".to_string(),
            json!({ "projectId": null }),
        ),
        (
            "POST",
            "/api/projects".to_string(),
            json!({ "name": "Mine" }),
        ),
        ("PUT", format!("/api/projects/{pid}/rundown"), json!([])),
        ("DELETE", format!("/api/projects/{pid}"), json!(null)),
        (
            "PUT",
            "/api/folders".to_string(),
            json!({ "folders": [], "assign": {} }),
        ),
    ] {
        air.request(method, &path, Some(&body))
            .expect(403, &format!("{method} {path}"));
    }
    // Neither: not even a simulation. Their training project is theirs.
    let none = on(&w, "st-none", "Accueil", "", "");
    none.post(
        "/api/simulate",
        json!({ "channelId": "main", "projectId": pid }),
    )
    .expect(403, "a simulation of a channel that is not there");
    let r = none.post("/api/learn", json!({}));
    r.expect(200, "learn");
    let mine = r.json()["project"].as_str().unwrap().to_string();
    let p = none.get_json(&format!("/api/projects/{mine}"));
    none.put(&format!("/api/projects/{mine}/zones"), p["zones"].clone())
        .expect_ok("the training project");
    // An API key is not concerned.
    let (key, _) = w.key("Automate", "admin", "operator");
    let key = w.server.anonymous().with_key(&key);
    key.post_empty(&format!("/api/v1/main/out/{zone}"))
        .expect(200, "an API key");
}

#[test]
fn one_station_at_a_time_drives_a_channel() {
    let w = World::new();
    let (pid, item) = (&w.show.project, &w.show.item);
    let take = format!("/api/channels/main/items/{item}/take");
    let out = json!({ "action": "clear" });
    let a = on(&w, "st-a", "Poste 1", "main", "main");
    let b = on(&w, "st-b", "Poste 2", "main", "main");
    a.put("/api/channels/main/project", json!({ "projectId": pid }))
        .expect(204, "load");
    // An API key takes nothing: the channel stays free.
    let (key, _) = w.key("Automate", "admin", "operator");
    let key = w.server.anonymous().with_key(&key);
    key.post_empty("/api/v1/main/next")
        .expect(200, "an API key");
    a.post_empty(&take).expect(200, "free: taken");
    for r in [
        b.post_empty(&take),
        b.post("/api/channels/main/command", out.clone()),
        b.post_empty("/api/channels/main/undo"),
        b.post_empty("/api/v1/main/next"),
        b.put("/api/channels/main/project", json!({ "projectId": null })),
    ] {
        r.expect(409, "held");
        assert_eq!(r.text(), "Poste 1 has control of this channel");
    }
    key.post_empty(&take).expect(200, "still an API key");
    // Someone else on the same station.
    let c = on(&w, "st-a", "Poste 1", "main", "main");
    c.post_empty(&take).expect(200, "the same station");
    // Taken over: nothing changes on air, the first station is refused.
    let before = on_air(&a.get_json("/api/channels/main/state")).len();
    b.post_empty("/api/channels/main/hand").expect(204, "take");
    assert_eq!(
        on_air(&a.get_json("/api/channels/main/state")).len(),
        before
    );
    let r = a.post("/api/channels/main/command", out.clone());
    r.expect(409, "taken over");
    assert_eq!(r.text(), "Poste 2 has control of this channel");
    // The zones the first one held come with it: everything goes out.
    let r = b.post("/api/channels/main/command", out);
    r.expect(200, "clear");
    assert!(on_air(&r.json()).is_empty(), "{}", r.text());
    key.post_empty("/api/channels/main/hand")
        .expect(400, "never an API key");
    // In the as-run log.
    let log = w.admin.get_json("/api/asrun");
    let entries = log
        .as_array()
        .or_else(|| log["entries"].as_array())
        .unwrap();
    let e = entries.iter().find(|e| e["action"] == "hand").unwrap();
    assert_eq!(
        (&e["label"], &e["detail"]),
        (&json!("Poste 2"), &json!("Poste 1"))
    );
}
