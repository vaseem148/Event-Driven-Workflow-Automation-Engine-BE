//! The program is killed in the middle of its work, again and again, while the bank next door makes trouble too.
//! In the end every order has been paid once and sent once.
#![allow(clippy::unwrap_used)]

use std::{
    collections::HashMap,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, Uri},
};
use barid_engine::dice::Dice;
use reqwest::{Client, Method};
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::sleep};

const ORDERS: usize = 80;
const KILLS: usize = 8;

/// What a bank keeps in its books: for every request that it has not seen before, what was done.
#[derive(Default)]
struct Books {
    done: HashMap<String, (String, String)>,
    asked: usize,
}

/// It is slow, it breaks before it has done something, and it breaks after it has done something.
async fn bank(books: Arc<Mutex<Books>>) -> String {
    let dice = Arc::new(Mutex::new(Dice::of("bank")));
    let app = Router::new().fallback(move |uri: Uri, h: HeaderMap, Json(v): Json<Value>| {
        let (wait, luck) = {
            let mut d = dice.lock().unwrap();
            (d.within(0, 60), d.within(0, 99))
        };
        let books = books.clone();
        async move {
            sleep(Duration::from_millis(wait as u64)).await;
            let key = h.get("idempotency-key").unwrap().to_str().unwrap().to_owned();
            let mut b = books.lock().unwrap();
            b.asked += 1;
            if luck < 15 {
                return (StatusCode::INTERNAL_SERVER_ERROR, "it fell over");
            }
            b.done.entry(key).or_insert((uri.path().to_owned(), v["order"].as_str().unwrap().to_owned()));
            if luck < 30 {
                (StatusCode::BAD_GATEWAY, "it was done, but nobody hears about it")
            } else {
                (StatusCode::OK, "{}")
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    at
}

struct Barid {
    port: u16,
    child: Child,
}

impl Barid {
    fn start(port: u16, data: &Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_barid"))
            .env("PORT", port.to_string())
            .env("DATA", data)
            .env("ALLOW_PRIVATE", "1")
            .env("RUST_LOG", "warn")
            .stdout(Stdio::inherit())
            .spawn()
            .unwrap();
        Self { port, child }
    }

    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Barid {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Web {
    http: Client,
    at: String,
    key: String,
}

impl Web {
    /// As often as it takes: whoever sends an order also tries again when nobody answers.
    async fn ask(&self, method: Method, path: &str, body: Value) -> Value {
        let start = Instant::now();
        loop {
            let r = self.http.request(method.clone(), format!("{}{path}", self.at)).bearer_auth(&self.key);
            let r = if method == Method::GET {
                r
            } else {
                r.header("content-type", "application/json").body(body.to_string())
            };
            if let Ok(answer) = r.send().await {
                let status = answer.status();
                if let Ok(text) = answer.text().await {
                    assert!(status.is_success(), "{path}: {status} {text}");
                    return serde_json::from_str(&text).unwrap();
                }
            }
            assert!(start.elapsed() < Duration::from_secs(20), "nobody answers at {path}");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_again_and_again() {
    let folder = tempfile::tempdir().unwrap();
    let books = Arc::new(Mutex::new(Books::default()));
    let bank = bank(books.clone()).await;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut barid = Barid::start(port, folder.path());

    #[allow(deprecated)] // Only because it has no post-quantum algorithms.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
    let mut web = Web { http, at: format!("http://127.0.0.1:{}", barid.port), key: String::new() };
    web.key =
        web.ask(Method::POST, "/api/offices", json!({ "name": "Unlucky" })).await["key"].as_str().unwrap().to_owned();
    web.ask(Method::POST, "/api/owner", json!({ "email": "a@shop.example", "password": "long enough" })).await;
    web.ask(Method::POST, "/api/real", json!({})).await;
    let s = |id: &str, kind: &str, with: Value| json!({ "id": id, "kind": kind, "key": id, "name": id, "x": 0, "y": 0, "with": with });
    let ask = |id: &str| {
        let with = json!({ "url": format!("{bank}/{id}"), "body": "{ order: order.id }", "times": 20, "pause": "0.1 seconds", "most": "0.3 seconds" });
        s(id, "ask", with)
    };
    let tube = |from: &str, to: &str| json!({ "from": from, "out": "out", "to": to });
    let plan = json!({
        "stations": [
            s("order", "hook", json!({ "once": "event.id" })), ask("pay"),
            s("rest", "wait", json!({ "long": "0.2 seconds" })), ask("send"), ask("tell"),
        ],
        "tubes": [tube("order", "pay"), tube("pay", "rest"), tube("rest", "send"), tube("rest", "tell")],
    });
    let flow = web.ask(Method::POST, "/api/flows", json!({ "name": "Order", "plan": plan })).await["id"].clone();
    web.ask(Method::POST, &format!("/api/flows/{flow}/publish"), json!({})).await;
    let code = web.ask(Method::GET, &format!("/api/flows/{flow}"), Value::Null).await["hooks"][0][1]
        .as_str()
        .unwrap()
        .to_owned();

    let web = Arc::new(web);
    let shop = {
        let (web, path) = (web.clone(), format!("/in/{code}"));
        tokio::spawn(async move {
            let mut runs = HashMap::new();
            for n in 0..ORDERS {
                let said = web.ask(Method::POST, &path, json!({ "id": format!("N{n}") })).await;
                runs.insert(said["run"].to_string(), n);
                sleep(Duration::from_millis(40)).await;
            }
            runs.len()
        })
    };
    let mut dice = Dice::of("lightning");
    for _ in 0..KILLS {
        sleep(Duration::from_millis(dice.within(250, 900) as u64)).await;
        barid.kill();
        barid = Barid::start(port, folder.path());
    }
    assert_eq!(shop.await.unwrap(), ORDERS, "every order has a run of its own");

    let start = Instant::now();
    loop {
        let office = web.ask(Method::GET, "/api/office", Value::Null).await;
        assert_eq!(office["dead"], 0, "{office}");
        if office["moving"] == 0 && office["waiting"] == 0 {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "it never gets done: {office}");
        sleep(Duration::from_millis(50)).await;
    }
    let books = books.lock().unwrap();
    let mut many: HashMap<&(String, String), usize> = HashMap::new();
    books.done.values().for_each(|d| *many.entry(d).or_default() += 1);
    for n in 0..ORDERS {
        for path in ["/pay", "/send", "/tell"] {
            assert_eq!(many.get(&(path.to_owned(), format!("N{n}"))), Some(&1), "{path} for order N{n}");
        }
    }
    assert_eq!(books.done.len(), 3 * ORDERS);
    println!("{} requests for {} things that had to be done", books.asked, books.done.len());
}
