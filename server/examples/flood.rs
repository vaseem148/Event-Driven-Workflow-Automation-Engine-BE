//! How many webhooks one office takes in a second, when every one of them is on the disk before it is answered.
//!
//!     cargo run --release --example flood
#![allow(clippy::unwrap_used)]

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use barid_server::{
    app::{App, Config},
    router,
};
use reqwest::Client;
use serde_json::{Value, json};
use tokio::net::TcpListener;

const FOR: Duration = Duration::from_secs(5);

async fn post(http: &Client, key: &str, url: String, body: Value) -> Value {
    let r = http.post(url).bearer_auth(key).header("content-type", "application/json").body(body.to_string());
    let answer = r.send().await.unwrap();
    assert!(answer.status().is_success(), "{}", answer.status());
    serde_json::from_str(&answer.text().await.unwrap()).unwrap()
}

#[tokio::main]
async fn main() {
    let folder = tempfile::tempdir().unwrap();
    let config = Config {
        port: 0,
        data: folder.path().to_owned(),
        web_origins: vec![],
        web_dir: None,
        proxy: false,
        most: 5,
        practice_days: 7,
        // What is measured is the disk, not the limit.
        hook_rate: 1_000_000,
        key: None,
        private: false,
    };
    let app = App::new(config).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, router(app).into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });

    let http = Client::new();
    let start = Instant::now();
    let key = post(&http, "", format!("{at}/api/offices"), json!({ "name": "Flood" })).await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    println!("an office with two days behind it: {} ms", start.elapsed().as_millis());
    post(&http, &key, format!("{at}/api/owner"), json!({ "email": "a@shop.example", "password": "long enough" })).await;
    post(&http, &key, format!("{at}/api/real"), json!({})).await;
    let s = |id: &str, kind: &str, with: Value| json!({ "id": id, "kind": kind, "key": id, "name": id, "x": 0, "y": 0, "with": with });
    let plan = json!({
        "stations": [
            s("order", "hook", json!({ "once": "event.number" })),
            s("sum", "shape", json!({ "fields": [["total", "order.items.sum(i => i.many * i.price)"]] })),
            s("rest", "wait", json!({ "long": "1 day" })),
        ],
        "tubes": [{ "from": "order", "out": "out", "to": "sum" }, { "from": "sum", "out": "out", "to": "rest" }],
    });
    let flow =
        post(&http, &key, format!("{at}/api/flows"), json!({ "name": "Flood", "plan": plan })).await["id"].clone();
    post(&http, &key, format!("{at}/api/flows/{flow}/publish"), json!({})).await;
    let r = http.get(format!("{at}/api/flows/{flow}")).bearer_auth(&key).send().await.unwrap();
    let f: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    let hook = format!("{at}/in/{}", f["hooks"][0][1].as_str().unwrap());

    for lines in [1, 16, 128] {
        let start = Instant::now();
        let all = (0..lines).map(|line| {
            let (http, hook) = (http.clone(), hook.clone());
            tokio::spawn(async move {
                let mut took = vec![];
                while start.elapsed() < FOR {
                    let body = json!({
                        "number": format!("{lines}-{line}-{}", took.len()), "name": "Noor", "phone": "+971500000001",
                        "items": [{ "name": "Lamp", "many": 2, "price": 129.5 }, { "name": "Shelf", "many": 1, "price": 340 }],
                    });
                    let one = Instant::now();
                    let r = http.post(&hook).header("content-type", "application/json").body(body.to_string());
                    let answer = r.send().await.unwrap();
                    assert_eq!(answer.status(), 202);
                    answer.bytes().await.unwrap();
                    took.push(one.elapsed());
                }
                took
            })
        });
        let mut took = vec![];
        for one in all.collect::<Vec<_>>() {
            took.extend(one.await.unwrap());
        }
        let secs = start.elapsed().as_secs_f64();
        took.sort_unstable();
        let at = |part: f64| took[((took.len() - 1) as f64 * part) as usize].as_secs_f64() * 1000.0;
        println!(
            "{lines:>3} at the same time: {:>6.0} a second, half within {:.1} ms, 99 of 100 within {:.1} ms",
            took.len() as f64 / secs,
            at(0.5),
            at(0.99)
        );
    }
}
