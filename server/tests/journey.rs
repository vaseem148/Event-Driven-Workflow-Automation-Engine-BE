//! Orders go through an office, over HTTP, and nobody sees what is not theirs.
#![allow(clippy::unwrap_used)]

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    body::Body,
    extract::connect_info::MockConnectInfo,
    http::{HeaderMap, Request, StatusCode},
};
use barid_server::{
    app::{App, Config, Shared},
    router,
    runs::first_due,
};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use tower::ServiceExt;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

struct World {
    app: Shared,
    web: Router,
    _folder: tempfile::TempDir,
}

fn world(private: bool) -> World {
    let folder = tempfile::tempdir().unwrap();
    let config = Config {
        port: 0,
        data: folder.path().to_owned(),
        web_origins: vec![],
        web_dir: None,
        proxy: false,
        most: 5,
        practice_days: 7,
        hook_rate: 5_000,
        key: None,
        private,
    };
    let app = App::new(config).unwrap();
    let web = router(app.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5000))));
    World { app, web, _folder: folder }
}

struct Office<'a> {
    w: &'a World,
    key: String,
    id: String,
}

impl World {
    async fn ask(
        &self,
        key: &str,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, Value) {
        let mut r = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if !key.is_empty() {
            r = r.header("authorization", format!("Bearer {key}"));
        }
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let answer = self.web.clone().oneshot(r.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), 64 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A practice office in which the time stands still.
    async fn found(&self, name: &str) -> Office<'_> {
        let (status, v) = self.ask("", "POST", "/api/offices", &[], &json!({ "name": name }).to_string()).await;
        assert_eq!(status, 200, "{v}");
        let text = |k: &str| v[k].as_str().unwrap().to_owned();
        let o = Office { w: self, key: text("key"), id: text("id") };
        o.post("/api/clock", json!({ "speed": 0 })).await;
        o
    }

    async fn hook(&self, code: &str, headers: &[(&str, &str)], body: &str) -> (u16, Value) {
        let (s, v) = self.ask("", "POST", &format!("/in/{code}"), headers, body).await;
        (s.as_u16(), v)
    }
}

impl Office<'_> {
    async fn get(&self, path: &str) -> Value {
        let (status, v) = self.w.ask(&self.key, "GET", path, &[], "").await;
        assert_eq!(status, 200, "{path}: {v}");
        v
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let (status, v) = self.w.ask(&self.key, "POST", path, &[], &body.to_string()).await;
        assert!(status.is_success(), "{path}: {status} {v}");
        v
    }

    async fn fails(&self, method: &str, path: &str, body: Value) -> (u16, String) {
        let (status, v) = self.w.ask(&self.key, method, path, &[], &body.to_string()).await;
        assert!(!status.is_success(), "{path}: {v}");
        (status.as_u16(), v["code"].as_str().unwrap_or_default().to_owned())
    }

    /// Lets time go by, until there is nothing left to do in it.
    async fn ahead(&self, ms: i64) {
        self.post("/api/clock", json!({ "ahead": ms })).await;
        let office = self.w.app.office(&self.id).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            let quiet = office
                .write(|desk| Ok(first_due(desk.tx, desk.memory)?.is_none_or(|d| d.at > desk.line.now())))
                .await
                .unwrap();
            if quiet {
                return;
            }
        }
        panic!("it never gets quiet");
    }

    async fn flow(&self, name: &str, plan: Value) -> i64 {
        let id = self.post("/api/flows", json!({ "name": name, "plan": plan })).await["id"].as_i64().unwrap();
        self.post(&format!("/api/flows/{id}/publish"), json!({})).await;
        id
    }

    async fn code(&self, flow: i64) -> String {
        self.get(&format!("/api/flows/{flow}")).await["hooks"][0][1].as_str().unwrap().to_owned()
    }

    /// The stations that a run has left, one after the other.
    async fn way(&self, run: &Value) -> Vec<String> {
        let r = self.get(&format!("/api/runs/{run}")).await;
        let facts = r["facts"].as_array().unwrap().iter().map(|f| &f[1]);
        let mut way: Vec<String> = facts
            .filter(|f| matches!(f["is"].as_str(), Some("passed" | "shared" | "died")))
            .map(|f| match (f["is"].as_str(), f["out"].as_str()) {
                (Some("died"), _) => format!("{} died", f["at"].as_str().unwrap()),
                (_, Some("out") | None) => f["at"].as_str().unwrap().to_owned(),
                (_, Some(out)) => format!("{}.{out}", f["at"].as_str().unwrap()),
            })
            .collect();
        way.push(r["status"].as_str().unwrap().to_owned());
        way
    }
}

fn s(id: &str, kind: &str, with: Value) -> Value {
    json!({ "id": id, "kind": kind, "key": id, "name": id, "x": 0, "y": 0, "with": with })
}

fn line(stations: Vec<Value>) -> Value {
    let ids: Vec<String> = stations.iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect();
    let tubes: Vec<Value> = ids.windows(2).map(|w| json!({ "from": w[0], "out": "out", "to": w[1] })).collect();
    json!({ "stations": stations, "tubes": tubes })
}

fn say(id: &str, text: &str) -> Value {
    s(id, "tell", json!({ "by": "phone", "to": "+971500000001", "text": text }))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_office_has_a_past() {
    let w = world(false);
    let o = w.found("  Blue   Door ").await;
    let me = o.get("/api/office").await;
    assert_eq!((me["name"].as_str(), me["practice"].as_bool()), (Some("Blue Door"), Some(true)));
    assert!(me["today"].as_i64().unwrap() > 50, "{me}");
    assert!(me["dead"].as_i64().unwrap() > 0, "the phone was dead yesterday: {me}");
    let flows = o.get("/api/flows").await;
    assert_eq!(flows.as_array().unwrap().len(), 4);
    for f in flows.as_array().unwrap() {
        assert_eq!(
            (f["version"].as_i64(), f["live"].as_bool(), f["changed"].as_bool()),
            (Some(1), Some(true), Some(false))
        );
    }
    let dead = o.get("/api/dead").await;
    let why = "503 closed at the moment, after 5 tries";
    assert!(dead.as_array().unwrap().iter().any(|d| d["why"] == why && d["many"].as_i64() > Some(1)), "{dead}");
    let door = o.get("/api/flows/1").await;
    assert!(door["passed"].as_array().unwrap().len() > 12, "{door}");
    let list = o.get("/api/runs?flow=1").await;
    assert_eq!(list.as_array().unwrap().len(), 60);
    let one = list[0]["title"].as_str().unwrap().split(' ').next().unwrap();
    assert_eq!(o.get(&format!("/api/runs?find={one}")).await[0]["id"], list[0]["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_letter_flies_again() {
    let w = world(false);
    let o = w.found("Dead letters").await;
    let flow =
        o.flow("Say it", line(vec![s("a", "hand", json!({})), say("b", "Hello {{ a.name }}"), say("c", "Bye")])).await;
    o.post("/api/town", json!({ "service": "phone", "mood": "down" })).await;
    let run = o.post(&format!("/api/flows/{flow}/send"), json!({ "data": { "name": "Noor" } })).await["run"].clone();
    o.ahead(30_000).await;
    assert_eq!(o.way(&run).await, ["a", "moving"]);
    o.ahead(HOUR).await;
    assert_eq!(o.way(&run).await, ["a", "b died", "dead"]);
    o.post("/api/town", json!({ "service": "phone", "mood": "fine" })).await;
    let dead = o.get("/api/dead").await;
    let d = dead.as_array().unwrap().iter().find(|d| d["flow"] == flow).unwrap();
    assert_eq!((d["many"].as_i64(), d["kind"].as_str()), (Some(1), Some("tell")));
    let same = json!({ "flow": flow, "station": "b", "why": d["why"], "what": "revive" });
    assert_eq!(o.post("/api/dead", same).await["done"], 1);
    o.ahead(MINUTE).await;
    assert_eq!(o.way(&run).await, ["a", "b died", "b", "c", "done"]);
    let town = o.get("/api/town").await;
    let texts: Vec<&str> = town["letters"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect();
    assert!(texts.contains(&"Hello Noor") && texts.contains(&"Bye"), "{texts:?}");
    // Dropping the others empties the box.
    for d in o.get("/api/dead").await.as_array().unwrap() {
        o.post("/api/dead", json!({ "flow": d["flow"], "station": d["station"], "why": d["why"], "what": "drop" }))
            .await;
    }
    assert_eq!(o.get("/api/dead").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn letters_come_in_once_and_signed() {
    let w = world(false);
    let o = w.found("Hooks").await;
    o.w.ask(&o.key, "PUT", "/api/secrets/SHOP", &[], r#"{"text":"Jefe"}"#).await;
    let hook = s("a", "hook", json!({ "once": "event.number", "secret": "SHOP" }));
    let flow = o.flow("Signed", line(vec![hook, say("b", "{{ a.number }}")])).await;
    let code = o.code(flow).await;
    let sign = |body: &str| {
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"Jefe").unwrap();
        mac.update(body.as_bytes());
        mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let body = r#"{"number":"N1","name":"Noor"}"#;
    assert_eq!(w.hook(&code, &[], body).await.0, 401);
    assert_eq!(w.hook(&code, &[("x-signature", &sign("other"))], body).await.0, 401);
    let (status, first) = w.hook(&code, &[("x-signature", &format!("sha256={}", sign(body)))], body).await;
    assert_eq!((status, first["again"].as_bool()), (202, Some(false)));
    let (status, second) = w.hook(&code, &[("x-signature", &sign(body))], body).await;
    assert_eq!((status, &second["run"], second["again"].as_bool()), (200, &first["run"], Some(true)));
    assert_eq!(w.hook(&code, &[], "{no json").await.0, 422);
    assert_eq!(w.hook(&format!("{}{}", o.id, "0".repeat(16)), &[], body).await.0, 404);
    assert_eq!(w.hook("nowhere", &[], body).await.0, 404);
    let deep = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    assert_eq!(w.hook(&code, &[("x-signature", &sign(&deep))], &deep).await.0, 422);
    o.post(&format!("/api/flows/{flow}/switch"), json!({ "on": false })).await;
    assert_eq!(w.hook(&code, &[("x-signature", &sign(body))], body).await.0, 503);
    // The address stays when a new version comes out.
    o.post(&format!("/api/flows/{flow}/publish"), json!({})).await;
    assert_eq!(o.code(flow).await, code);
}

#[tokio::test(flavor = "multi_thread")]
async fn capsules_stay_on_their_version() {
    let w = world(false);
    let o = w.found("Versions").await;
    let plan =
        |text: &str| line(vec![s("a", "hand", json!({})), s("b", "wait", json!({ "long": "1 hour" })), say("c", text)]);
    let flow = o.flow("Two", plan("old")).await;
    let send = format!("/api/flows/{flow}/send");
    let first = o.post(&send, json!({})).await["run"].clone();
    let path = format!("/api/flows/{flow}");
    let save = |rev: i64, p: Value| json!({ "rev": rev, "plan": p }).to_string();
    let (status, v) = w.ask(&o.key, "PUT", &path, &[], &save(1, plan("new"))).await;
    assert_eq!((status.as_u16(), v["rev"].as_i64()), (200, Some(2)));
    // Somebody else still has the first draft open.
    let (status, v) = w.ask(&o.key, "PUT", &path, &[], &save(1, plan("mine"))).await;
    assert_eq!((status.as_u16(), v["code"].as_str()), (409, Some("rev")));
    assert_eq!(o.post(&format!("{path}/publish"), json!({})).await["version"], 2);
    let second = o.post(&send, json!({})).await["run"].clone();
    o.ahead(2 * HOUR).await;
    let letters = o.get("/api/town").await["letters"].clone();
    let of = |run: &Value| letters.as_array().unwrap().iter().find(|l| l["run"] == *run).unwrap()["text"].clone();
    assert_eq!((of(&first), of(&second)), (json!("old"), json!("new")));
    // A draft with a mistake in it stays a draft.
    w.ask(&o.key, "PUT", &path, &[], &save(2, plan("{{ b. }}"))).await;
    assert_eq!(o.fails("POST", &format!("{path}/publish"), json!({})).await, (422, "problems".into()));
    let v = o.get(&format!("{path}/versions")).await;
    assert_eq!((v[0]["number"].as_i64(), v[1]["number"].as_i64(), v.as_array().unwrap().len()), (Some(2), Some(1), 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_answered_once() {
    let w = world(false);
    let o = w.found("Questions").await;
    let ask = s("b", "person", json!({ "title": "Send {{ a.n }}?", "yes": "Send", "long": "2 hours" }));
    let mut plan = line(vec![s("a", "hand", json!({})), ask, say("c", "sent by {{ b.by }}")]);
    plan["tubes"][1]["out"] = "yes".into();
    let flow = o.flow("Ask", plan).await;
    let run = o.post(&format!("/api/flows/{flow}/send"), json!({ "data": { "n": 7 } })).await["run"].clone();
    let code = o.get(&format!("/api/runs/{run}")).await["questions"][0]["code"].as_str().unwrap().to_owned();
    let open = o.get("/api/questions").await;
    assert_eq!(open.as_array().unwrap().iter().filter(|q| q["run"] == run).count(), 1, "{open}");
    // The link works without a device.
    let (status, q) = w.ask("", "GET", &format!("/api/ask/{code}"), &[], "").await;
    assert_eq!(
        (status.as_u16(), q["title"].as_str(), q["yes"].as_str(), q["no"].as_str()),
        (200, Some("Send 7?"), Some("Send"), Some("No"))
    );
    let yes = r#"{"yes":true,"who":"Maya"}"#;
    assert_eq!(w.ask("", "POST", &format!("/api/ask/{code}"), &[], yes).await.0, 200);
    assert_eq!(w.ask("", "POST", &format!("/api/ask/{code}"), &[], yes).await.0, 409);
    o.ahead(MINUTE).await;
    assert_eq!(o.way(&run).await, ["a", "b.yes", "c", "done"]);
    // Other people in town get letters in the same minute.
    let town = o.get("/api/town").await;
    let mine: Vec<&Value> = town["letters"].as_array().unwrap().iter().filter(|l| l["run"] == run).collect();
    assert_eq!((mine.len(), mine[0]["text"].as_str()), (1, Some("sent by Maya")));
    let run = o.post(&format!("/api/flows/{flow}/send"), json!({ "data": { "n": 8 } })).await["run"].clone();
    // The manager in town would be quicker, so this time there is none.
    let office = w.app.office(&o.id).unwrap();
    office.write(|desk| Ok(desk.tx.execute("DELETE FROM coming WHERE what = 'manager'", [])?)).await.unwrap();
    o.ahead(3 * HOUR).await;
    assert_eq!(o.way(&run).await, ["a", "b.late", "done"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn events_find_those_who_wait() {
    let w = world(false);
    let o = w.found("Events").await;
    let listen =
        s("c", "wait", json!({ "mode": "event", "event": "parcel.here", "about": "{{ a.n }}", "long": "2 hours" }));
    let flow = o
        .flow(
            "Wait",
            line(vec![
                s("a", "hand", json!({})),
                s("b", "wait", json!({ "long": "1 hour" })),
                listen,
                say("d", "{{ c.where }}"),
            ]),
        )
        .await;
    let send = format!("/api/flows/{flow}/send");
    let early = o.post(&send, json!({ "data": { "n": "P1" } })).await["run"].clone();
    // This one comes before anybody listens, and is not lost.
    o.post("/api/events", json!({ "event": "parcel.here", "about": "P1", "data": { "where": "door" } })).await;
    let late = o.post(&send, json!({ "data": { "n": "P2" } })).await["run"].clone();
    o.ahead(HOUR + MINUTE).await;
    assert_eq!(o.way(&early).await, ["a", "b", "c", "d", "done"]);
    assert_eq!(o.way(&late).await, ["a", "b", "waiting"]);
    o.post("/api/events", json!({ "event": "parcel.here", "about": "P3" })).await;
    assert_eq!(o.way(&late).await, ["a", "b", "waiting"]);
    o.post("/api/events", json!({ "event": "parcel.here", "about": "P2", "data": { "where": "roof" } })).await;
    o.ahead(MINUTE).await;
    assert_eq!(o.way(&late).await, ["a", "b", "c", "d", "done"]);
    let town = o.get("/api/town").await;
    assert!(town["letters"].as_array().unwrap().iter().any(|l| l["run"] == late && l["text"] == "roof"), "{town}");
    // Two workflows that start each other come to an end.
    let ping = |from: &str, to: &str| {
        line(vec![s("a", "heard", json!({ "event": from })), s("b", "post", json!({ "event": to, "about": "x" }))])
    };
    let one = o.flow("Ping", ping("ping", "pong")).await;
    let two = o.flow("Pong", ping("pong", "ping")).await;
    o.post("/api/events", json!({ "event": "ping", "about": "x" })).await;
    let many = |v: Value| v.as_array().unwrap().len();
    assert_eq!(
        many(o.get(&format!("/api/runs?flow={one}")).await) + many(o.get(&format!("/api/runs?flow={two}")).await),
        26
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_sees_what_is_not_theirs() {
    let w = world(false);
    let (a, b) = (w.found("First").await, w.found("Second").await);
    let flow = b.flow("Mine", line(vec![s("a", "hand", json!({})), say("b", "x")])).await;
    let run = b.post(&format!("/api/flows/{flow}/send"), json!({})).await["run"].clone();
    assert_eq!(a.fails("GET", &format!("/api/flows/{flow}"), json!(null)).await.0, 404);
    // Numbers are per office, so the first one has a run of this number, but not this run.
    let (_, theirs) = w.ask(&a.key, "GET", &format!("/api/runs/{run}"), &[], "").await;
    assert_ne!(theirs["name"], "Mine");
    let mixed = format!("{}{}", a.id, &b.key[a.id.len()..]);
    for key in ["", "nothing", &mixed, &b.key[..20]] {
        assert_eq!(w.ask(key, "GET", "/api/office", &[], "").await.0, 401, "{key}");
    }
    // Another device may look, and only look.
    let code = b.post("/api/devices", json!({ "name": "Tablet", "role": "watcher" })).await["code"].clone();
    let claim = json!({ "code": code }).to_string();
    let (_, v) = w.ask("", "POST", "/api/claim", &[], &claim).await;
    let watcher = Office { w: &w, key: v["key"].as_str().unwrap().to_owned(), id: b.id.clone() };
    assert_eq!(watcher.get("/api/office").await["role"], "watcher");
    assert_eq!(watcher.fails("PUT", &format!("/api/flows/{flow}"), json!({ "rev": 1, "name": "x" })).await.0, 403);
    assert_eq!(watcher.fails("DELETE", &format!("/api/flows/{flow}"), json!(null)).await.0, 403);
    assert_eq!(watcher.fails("POST", &format!("/api/flows/{flow}/send"), json!({})).await.0, 403);
    assert_eq!(watcher.fails("POST", &format!("/api/runs/{run}/stop"), json!({})).await.0, 403);
    let all = json!({ "flow": 1, "station": "x", "why": "y", "what": "drop" });
    assert_eq!(watcher.fails("POST", "/api/dead", all).await.0, 403);
    let door = |o: Value| o["hooks"].as_array().unwrap().len();
    assert_eq!((door(b.get("/api/flows/1").await), door(watcher.get("/api/flows/1").await)), (1, 0));
    assert_eq!(watcher.fails("GET", "/api/export", json!(null)).await.0, 403);
    assert_eq!(w.ask("", "POST", "/api/claim", &[], &claim).await.0, 410);
    // It listens. Once its key is taken away it hears no more, not even on the line that is open already.
    let listen = Request::builder().uri("/api/live").header("authorization", format!("Bearer {}", watcher.key));
    let line = w.web.clone().oneshot(listen.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(line.status(), 200);
    let heard = tokio::spawn(axum::body::to_bytes(line.into_body(), 1 << 20));
    b.post(&format!("/api/flows/{flow}/send"), json!({})).await;
    let devices = b.get("/api/devices").await;
    let tablet = &devices.as_array().unwrap().iter().find(|d| d["name"] == "Tablet").unwrap()["id"];
    assert_eq!(w.ask(&b.key, "DELETE", &format!("/api/devices/{tablet}"), &[], "").await.0, 200);
    b.post(&format!("/api/flows/{flow}/send"), json!({})).await;
    let heard = tokio::time::timeout(Duration::from_secs(10), heard).await.expect("the line stays open");
    let heard = String::from_utf8(heard.unwrap().unwrap().to_vec()).unwrap();
    assert!(heard.contains("data:") && !heard.contains("devices"), "{heard}");
    assert_eq!(watcher.fails("GET", "/api/office", json!(null)).await.0, 401);
}

/// A bank next door, which remembers what it was asked.
async fn bank() -> (String, Arc<Mutex<Vec<(String, String, Value)>>>) {
    let seen = Arc::new(Mutex::new(vec![]));
    let mine = seen.clone();
    let app = Router::new().fallback(move |h: HeaderMap, Json(v): Json<Value>| {
        let text = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        mine.lock().unwrap().push((text("idempotency-key"), text("authorization"), v));
        async { Json(json!({ "receipt": "R1" })) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (at, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_office_talks_to_the_world() {
    let (at, seen) = bank().await;
    for private in [true, false] {
        let w = world(private);
        let o = w.found("Real").await;
        o.w.ask(&o.key, "PUT", "/api/secrets/BANK", &[], r#"{"text":"k-123"}"#).await;
        let ask = s(
            "b",
            "ask",
            json!({
                "url": format!("{at}/charge"), "headers": [["Authorization", "Bearer {{ secret.BANK }}"]], "body": "{ amount: a.total, why: secret.BANK }",
            }),
        );
        let flow = o.flow("Charge", line(vec![s("a", "hand", json!({})), ask])).await;
        assert_eq!(o.fails("POST", "/api/real", json!({})).await, (409, "owner".into()));
        o.post("/api/owner", json!({ "email": "a@shop.example", "password": "long enough" })).await;
        o.post("/api/real", json!({})).await;
        assert_eq!(o.get("/api/runs").await, json!([]));
        assert_eq!(o.fails("POST", "/api/clock", json!({ "speed": 60 })).await.0, 409);
        let run = o.post(&format!("/api/flows/{flow}/send"), json!({ "data": { "total": 12.5 } })).await["run"].clone();
        let start = Instant::now();
        while o.get(&format!("/api/runs/{run}")).await["status"] == "moving" && start.elapsed().as_secs() < 10 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let r = o.get(&format!("/api/runs/{run}")).await;
        assert!(!r.to_string().contains("k-123"), "the secret is in the journal: {r}");
        if private {
            assert_eq!(o.way(&run).await, ["a", "b", "done"]);
            assert_eq!(r["facts"][3][1]["value"]["body"]["receipt"], "R1", "{r}");
            let seen = seen.lock().unwrap();
            let (key, bearer, body) = &seen[0];
            assert_eq!((key, bearer.as_str()), (&format!("{}-{run}-0-1", o.id), "Bearer k-123"));
            assert_eq!(*body, json!({ "amount": 12.5, "why": "k-123" }));
        } else {
            assert_eq!(o.way(&run).await, ["a", "b died", "dead"]);
            assert!(r.to_string().contains("inside the house"), "{r}");
            assert_eq!(seen.lock().unwrap().len(), 1);
        }
        // And somebody who has only the password finds the office again.
        let (_, v) = w.ask("", "POST", "/api/in", &[], r#"{"email":"A@shop.example ","password":"long enough"}"#).await;
        assert_eq!(v["offices"][0]["id"], o.id);
        assert_eq!(w.ask("", "POST", "/api/in", &[], r#"{"email":"a@shop.example","password":"wrong"}"#).await.0, 401);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_office_is_gone() {
    let w = world(false);
    let o = w.found("Gone").await;
    let file = w.app.config.data.join("offices").join(format!("{}.db", o.id));
    assert!(file.exists());
    let (status, _) = w.ask(&o.key, "DELETE", "/api/office", &[], "").await;
    assert_eq!(status, 200);
    assert_eq!(w.ask(&o.key, "GET", "/api/office", &[], "").await.0, 401);
    // Its thread may need a moment to let go of the file.
    let start = Instant::now();
    while file.exists() && start.elapsed().as_secs() < 5 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = std::fs::remove_file(&file);
    }
    assert!(!file.exists());
}
