//! The viewer: sees the program and the projects, changes nothing.

use serde_json::{json, Value};

use crate::common::*;

#[test]
fn a_viewer_watches_everything_and_changes_nothing() {
    let w = World::new();
    let v = &w.viewer;
    let (pid, tid, item, zone) = (
        &w.show.project,
        &w.show.template,
        &w.show.item,
        &w.show.zone,
    );
    let (_, station) = declare_station(&w.admin, "Gallery");
    w.admin
        .put("/api/channels/main/project", json!({ "projectId": pid }))
        .expect(204, "load");
    w.admin
        .post_empty(&format!("/api/channels/main/items/{item}/take"))
        .expect(200, "on air");
    w.admin
        .delete(&format!("/api/channels/main/zones/{zone}/lock"))
        .expect(204, "free the zone");

    // What a viewer sees.
    let p = v.get_json(&format!("/api/projects/{pid}"));
    assert_eq!(p["name"], "Evening news");
    let st = v.get_json("/api/channels/main/state");
    assert_eq!(on_air(&st).len(), 1);
    let png = v.get("/api/channels/main/preview.png");
    png.expect(200, "the program picture");
    assert_eq!(png.header("content-type"), Some("image/png"));
    assert!(png.body.starts_with(b"\x89PNG"));
    let thumb = v.get(&format!(
        "/api/projects/{pid}/templates/{tid}/thumbnail.png?w=120"
    ));
    thumb.expect(200, "a thumbnail");
    assert!(thumb.body.starts_with(b"\x89PNG"));
    let export = v.get(&format!("/api/projects/{pid}/export"));
    export.expect(200, "export");
    assert!(export
        .header("content-disposition")
        .unwrap_or("")
        .contains(".strata.json"));
    assert!(v.get_json("/api/system")["config"].is_null(), "no settings");
    let me = v.get_json("/api/auth/state");
    assert_eq!(me["user"]["role"], "viewer");

    let before_project = w.admin.get_json(&format!("/api/projects/{pid}"));
    let before_state = on_air(&w.admin.get_json("/api/channels/main/state"));
    // Every change, refused — even at a production station.
    let template = content_template(tid, "Hacked", zone);
    let writes: Vec<(&str, String, Option<Value>)> = vec![
        (
            "POST",
            "/api/projects".into(),
            Some(json!({ "name": "Mine" })),
        ),
        (
            "PUT",
            format!("/api/projects/{pid}"),
            Some(
                json!({ "name": "Mine", "width": 1920, "height": 1080, "frameRate": { "num": 50, "den": 1 } }),
            ),
        ),
        ("DELETE", format!("/api/projects/{pid}"), None),
        (
            "PUT",
            format!("/api/projects/{pid}/templates/{tid}"),
            Some(template),
        ),
        (
            "POST",
            format!("/api/projects/{pid}/templates/{tid}/publish"),
            None,
        ),
        (
            "PUT",
            format!("/api/projects/{pid}/rundown"),
            Some(json!([])),
        ),
        (
            "PUT",
            format!("/api/projects/{pid}/playlists"),
            Some(json!([{ "id": "main", "name": "Mine" }])),
        ),
        (
            "POST",
            format!("/api/projects/{pid}/versions"),
            Some(json!({ "note": "x" })),
        ),
        (
            "PUT",
            "/api/channels/main/project".into(),
            Some(json!({ "projectId": null })),
        ),
        (
            "POST",
            "/api/channels/main/command".into(),
            Some(json!({ "action": "clear" })),
        ),
        ("POST", format!("/api/channels/main/items/{item}/out"), None),
        ("POST", "/api/channels/main/undo".into(), None),
        (
            "PUT",
            format!("/api/channels/main/zones/{zone}/lock"),
            Some(json!({})),
        ),
        (
            "POST",
            "/api/channels/main/schedule".into(),
            Some(json!({ "action": "out", "zone": zone, "when": { "kind": "in", "secs": 5 } })),
        ),
        ("POST", "/api/v1/main/clear".into(), None),
        (
            "POST",
            "/api/simulate".into(),
            Some(json!({ "channelId": "main", "projectId": pid })),
        ),
        ("POST", "/api/keys".into(), Some(json!({ "name": "Mine" }))),
        (
            "POST",
            "/api/data/sources".into(),
            Some(json!({ "id": "", "name": "Mine", "type": "push" })),
        ),
        (
            "PUT",
            "/api/folders".into(),
            Some(json!({ "folders": ["Mine"], "assign": {} })),
        ),
        ("PUT", "/api/colors".into(), Some(json!([]))),
        (
            "POST",
            "/api/stations".into(),
            Some(json!({ "name": "Mine" })),
        ),
        ("GET", "/api/stations".into(), None),
        ("GET", "/strata/settings".into(), None),
    ];
    at_station(v, &station, || {
        for (method, path, body) in &writes {
            let r = v.request(method, path, body.as_ref());
            assert_eq!(
                r.status,
                403,
                "{method} {path} as a viewer: {} {}",
                r.status,
                r.text()
            );
        }
        let r = v.raw("PUT", "/api/assets/mine.png", b"\x89PNG", "image/png");
        r.expect(403, "upload");
    });
    assert_eq!(
        w.admin.get_json(&format!("/api/projects/{pid}")),
        before_project,
        "the project is as it was"
    );
    assert_eq!(
        on_air(&w.admin.get_json("/api/channels/main/state")).len(),
        before_state.len(),
        "the program is as it was"
    );
    // Their own preferences are theirs.
    v.patch("/api/me/display", json!({ "rundownColumns": 3 }))
        .expect_ok("own display");
}
