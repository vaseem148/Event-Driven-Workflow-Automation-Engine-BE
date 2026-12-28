//! The doors that are open to everybody who knows the address: where orders come in, and where questions are answered.

use std::sync::Arc;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use barid_engine::{
    plan::{Hook, Plan},
    run::Ear,
    time,
    words::{Scope, Values, Words, show},
};
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{
    app::{ID, Shared, address, tidy},
    door::{Pass, Role},
    fault::{Answer, Fault},
    office::{self, Desk, Office},
};

pub fn routes() -> Router<Shared> {
    // An order may come from the page of a shop, which lives at another address.
    let any = SetResponseHeaderLayer::overriding(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    let door = Router::new().route("/in/{code}", post(come_in)).layer(DefaultBodyLimit::max(256 * 1024)).layer(any);
    Router::new().merge(door).route("/api/ask/{code}", get(look).post(say)).route("/api/events", post(event))
}

fn office(app: &Shared, code: &str) -> Answer<Arc<Office>> {
    let id = code.get(..ID).unwrap_or_default();
    app.office(id).map_err(|_| Fault::gone("Nobody lives at this address."))
}

/// `sha256=…` over the letters of the body, as many services do it.
fn signed(secret: &str, body: &[u8], given: Option<&str>) -> bool {
    let given = given.unwrap_or_default().trim();
    let given = given.strip_prefix("sha256=").unwrap_or(given);
    let bytes: Option<Vec<u8>> = given
        .as_bytes()
        .chunks(2)
        .map(|c| std::str::from_utf8(c).ok().filter(|c| c.len() == 2).and_then(|c| u8::from_str_radix(c, 16).ok()))
        .collect();
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    mac.update(body);
    // This takes the same time for every wrong signature.
    bytes.is_some_and(|b| mac.verify_slice(&b).is_ok())
}

/// The address somebody else's program sends to. What it gets back is already on the disk.
async fn come_in(
    State(app): State<Shared>,
    Path(code): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Answer<impl IntoResponse> {
    let known = code.clone();
    let office = app.on_disk(move |app| office(app, &known)).await?;
    let practice = office.line.practice.load(std::sync::atomic::Ordering::Relaxed);
    let rate = if practice { 5.0 } else { f64::from(app.config.hook_rate) };
    app.limits.take(format!("hook {}", office.id()), (rate * 4.0).max(60.0), 1.0 / rate)?;
    office.touch();
    let data: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).map_err(|e| Fault::wrong(format!("The body is no JSON: {e}.")))?
    };
    let signature = headers.get("x-signature").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let (run, again) = office
        .write(move |desk| {
            let row: Option<(i64, String, bool, String)> = desk
                .tx
                .prepare_cached(
                    "SELECT h.flow, h.station, f.live, v.plan FROM hooks h JOIN flows f ON f.id = h.flow
                     JOIN versions v ON v.id = f.version WHERE h.code = ?1",
                )?
                .query_row([&code], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            let (flow, station, live, plan) = row.ok_or_else(|| Fault::gone("Nobody lives at this address."))?;
            if !live {
                return Err(Fault::new(StatusCode::SERVICE_UNAVAILABLE, "off", "This workflow is switched off."));
            }
            let plan: Plan = serde_json::from_str(&plan)?;
            let with = plan.stations.into_iter().find(|s| s.id == station).map(|s| s.with).unwrap_or_default();
            let hook: Hook = serde_json::from_value(with.into())?;
            if !hook.secret.trim().is_empty() {
                let secret = desk.secret(hook.secret.trim());
                if !secret.is_some_and(|s| signed(&s, &body, signature.as_deref())) {
                    return Err(Fault::new(StatusCode::UNAUTHORIZED, "signature", "The signature does not fit."));
                }
            }
            let once = once(desk, &hook.once, &data)?;
            if !once.is_empty() {
                let before: Option<i64> = desk
                    .tx
                    .prepare_cached("SELECT run FROM once WHERE hook = ?1 AND key = ?2")?
                    .query_row((&code, &once), |r| r.get(0))
                    .optional()?;
                if let Some(run) = before {
                    return Ok((run, true));
                }
            }
            let run = desk.begin(flow, &station, data, "", 0)?;
            if !once.is_empty() {
                desk.tx
                    .prepare_cached("INSERT INTO once (hook, key, run, at) VALUES (?1, ?2, ?3, ?4)")?
                    .execute((&code, &once, run, desk.now))?;
            }
            Ok((run, false))
        })
        .await?;
    let status = if again { StatusCode::OK } else { StatusCode::ACCEPTED };
    Ok((status, Json(json!({ "run": run, "again": again }))))
}

/// What makes two letters the same one.
fn once(desk: &Desk, words: &str, data: &Value) -> Answer<String> {
    if words.trim().is_empty() {
        return Ok(String::new());
    }
    let wrong = |o: barid_engine::words::Oops| {
        Fault::wrong(format!("What makes this order the same as another one? {}", o.text))
    };
    let words = Words::read(words).map_err(wrong)?;
    let values: Values = [("event".to_owned(), Arc::new(data.clone()))].into();
    let fuel = std::cell::Cell::new(Scope::FUEL);
    let v = words.work_out(&Scope::new(&values, desk.now, desk.memory.east, &fuel)).map_err(wrong)?;
    Ok(show(&v).chars().take(200).collect())
}

/// The question behind a link that was sent to somebody. No device is needed for it.
async fn look(State(app): State<Shared>, Path(code): Path<String>) -> Answer<Json<Value>> {
    app.on_disk(move |app| {
        let office = office(app, &code)?;
        office.touch();
        let (now, east) = (office.now(), office.read_now(office::settings)?.east);
        office.read_now(|c| {
            let name = office::settings(c)?.name;
            let row = c
                .query_row(
                    "SELECT title, text, yes, no, asked, until, state, answered, who FROM questions WHERE code = ?1",
                    [&code],
                    |r| {
                        Ok(json!({
                            "office": name, "now": now, "east": east, "title": r.get::<_, String>(0)?,
                            "text": r.get::<_, String>(1)?, "yes": r.get::<_, String>(2)?, "no": r.get::<_, String>(3)?,
                            "asked": r.get::<_, i64>(4)?, "until": r.get::<_, i64>(5)?, "state": r.get::<_, String>(6)?,
                            "answered": r.get::<_, Option<i64>>(7)?, "who": r.get::<_, String>(8)?,
                        }))
                    },
                )
                .optional()?;
            row.map(Json).ok_or_else(|| Fault::gone("There is no such question."))
        })
    })
    .await
}

#[derive(Deserialize)]
struct Says {
    yes: bool,
    #[serde(default)]
    who: String,
}

async fn say(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(code): Path<String>,
    Json(s): Json<Says>,
) -> Answer<Json<Value>> {
    app.limits.take(format!("say {}", address(&app, &headers, peer)), 30.0, 5.0)?;
    let known = code.clone();
    let office = app.on_disk(move |app| office(app, &known)).await?;
    office.touch();
    let who = tidy(&s.who, 40);
    let who = if who.is_empty() { "somebody with the link".to_owned() } else { who };
    office.write(move |desk| desk.answer(&code, s.yes, &who)).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Event {
    event: String,
    #[serde(default)]
    about: String,
    #[serde(default)]
    data: Value,
}

/// Something has happened outside: a parcel was delivered, a bill was paid.
async fn event(pass: Pass, Json(e): Json<Event>) -> Answer<impl IntoResponse> {
    pass.only(&[Role::Maker])?;
    let name = e.event.trim().to_owned();
    if name.is_empty() || name.len() > 80 || !name.chars().all(|c| c.is_alphanumeric() || "._-/".contains(c)) {
        return Err(Fault::wrong("An event needs a name, for example parcel.delivered."));
    }
    if !barid_engine::words::fits(&e.data) {
        return Err(Fault::wrong("This is too big, or nested too deeply."));
    }
    let about = tidy(&e.about, 200);
    pass.office
        .write(move |desk| {
            let mut data = e.data;
            if data.is_null() {
                data = json!({ "at": time::iso(desk.now, desk.memory.east) });
            }
            desk.post(Ear { event: name, about }, data, 0);
            Ok(())
        })
        .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures() {
        // From RFC 4231, the second test case.
        let good = "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        let body = b"what do ya want for nothing?";
        assert!(signed("Jefe", body, Some(good)));
        assert!(signed("Jefe", body, Some(&good[7..])));
        assert!(!signed("Jeff", body, Some(good)));
        assert!(!signed("Jefe", b"something else", Some(good)));
        for bad in [None, Some(""), Some("sha256="), Some("sha256=zz"), Some(&good[..60])] {
            assert!(!signed("Jefe", body, bad));
        }
    }
}
