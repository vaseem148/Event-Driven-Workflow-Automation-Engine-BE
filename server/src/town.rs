//! The practice town, seen from the server: who has asked it for what, who comes by, and how fast the time goes.

use std::{collections::HashMap, sync::atomic::Ordering};

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use barid_engine::{
    cron::Cron,
    dice::Dice,
    run::{Ear, Job, Reply},
    time::{self, DAY, HOUR, MINUTE, Wall},
    town::{self, Asked, Mood, SERVICES},
};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    app::{Shared, tidy},
    door::{Pass, Role},
    fault::{Answer, Fault},
    office::{self, Clock, Desk, Said, put},
};

pub type Moods = HashMap<String, Mood>;

pub fn moods(c: &Connection) -> Answer<Moods> {
    Ok(office::get(c, "moods")?.unwrap_or_default())
}

/// Somebody in town is asked for something. The answer is made up at once and written down, and arrives a little later.
pub fn ask(desk: &mut Desk, run: i64, job: &Job, path: &str) -> Answer<()> {
    let said = |reply| Said { run, token: job.token, call: job.call, reply };
    if !desk.line.practice.load(Ordering::Relaxed) {
        let why = "The town is only there for practice. Put in the address of your own service".to_owned();
        desk.out.said.push((desk.now, said(Reply::Refused(why))));
        return Ok(());
    }
    let speed = desk.line.clock().speed.max(1);
    let before: Option<(u32, u16, String)> = desk
        .tx
        .prepare_cached("SELECT times, status, answer FROM asked WHERE key = ?1")?
        .query_row([&job.key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    // The same key again after it went well: the same answer, and nothing is done a second time.
    if let Some((_, status, answer)) = before.as_ref().filter(|b| b.1 < 500) {
        let reply = Reply::Answer { status: *status, body: serde_json::from_str(answer)?, after: None };
        desk.out.said.push((desk.now + 300 * speed, said(reply)));
        return Ok(());
    }
    let times = before.map_or(0, |b| b.0) + 1;
    let service = town::service(path);
    let mood = moods(desk.tx)?.get(service).copied().unwrap_or_default();
    let (method, body, now, east) = (&job.request.method, &job.request.body, desk.now, desk.memory.east);
    let a = town::answer(&Asked { method, path, body, key: &job.key, times, now, east }, mood);
    let at = now + a.took * speed;
    desk.tx
        .prepare_cached(
            "INSERT INTO asked (key, run, service, path, times, status, answer, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT DO UPDATE SET times = ?5, status = ?6, answer = ?7, at = ?8",
        )?
        .execute((&job.key, run, service, path, times, a.status, a.body.to_string(), at))?;
    if let Some(l) = a.letter {
        desk.tx
            .prepare_cached("INSERT INTO letters (at, run, way, who, subject, text) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute((at, run, l.by, &l.to, &l.subject, &l.text))?;
        desk.out.news.push(json!({
            "what": "letter", "id": desk.tx.last_insert_rowid(), "at": at, "run": run, "way": l.by, "who": l.to,
            "subject": l.subject, "text": l.text,
        }));
    }
    for l in a.later {
        desk.tx
            .prepare_cached("INSERT INTO coming (at, what, event, about, data) VALUES (?1, 'event', ?2, ?3, ?4)")?
            .execute((now + l.after, l.event, &l.about, l.data.to_string()))?;
    }
    desk.out.said.push((at, said(Reply::Answer { status: a.status, body: a.body, after: None })));
    Ok(())
}

/// Something that was planned for this moment.
pub fn come(desk: &mut Desk, at: i64, what: &str, event: &str, about: &str, data: &str) -> Answer<()> {
    match what {
        "event" => {
            desk.post(Ear { event: event.into(), about: about.into() }, serde_json::from_str(data)?, 0);
        }
        "cron" => clock(desk, at, event, about.parse()?)?,
        "manager" => {
            let open = "SELECT 1 FROM questions WHERE code = ?1 AND state = 'open'";
            if desk.tx.query_row(open, [about], |_| Ok(())).optional()?.is_some() {
                desk.answer(about, town::manager(about).1, "the manager")?;
            }
        }
        "mood" => set_mood(desk, event, serde_json::from_str(data)?)?,
        "order" | "lead" => {
            let (n, mut dice) = number(desk, what)?;
            let hour = Wall::at(at, desk.memory.east).hour;
            let mean = match (what, (8..22).contains(&hour)) {
                ("order", true) => 8 * MINUTE,
                ("order", false) => 70 * MINUTE,
                (_, true) => 55 * MINUTE,
                (_, false) => 5 * HOUR,
            };
            let (data, sample) =
                if what == "order" { (town::order(&mut dice, n), "door") } else { (town::lead(&mut dice), "lead") };
            let next = at + dice.wait(mean as f64).clamp(40_000, 6 * HOUR);
            desk.tx.execute("INSERT INTO coming (at, what) VALUES (?1, ?2)", (next, what))?;
            bring(desk, sample, data)?;
        }
        _ => tracing::warn!("{}: nobody knows what “{what}” is", desk.line.id),
    }
    Ok(())
}

fn number(desk: &Desk, what: &str) -> Answer<(i64, Dice)> {
    let n = office::get::<i64>(desk.tx, what)?.unwrap_or(1_040) + 1;
    put(desk.tx, what, &n)?;
    Ok((n, Dice::of(&format!("{} {what} {n}", desk.line.id))))
}

/// To the workflow that was made for this, if it is still there and switched on.
fn bring(desk: &mut Desk, sample: &str, data: Value) -> Answer<Option<i64>> {
    let to: Option<(i64, String)> = desk
        .tx
        .prepare_cached(
            "SELECT h.flow, h.station FROM hooks h JOIN flows f ON f.id = h.flow
             WHERE f.sample = ?1 AND f.live = 1 AND f.version IS NOT NULL ORDER BY f.id LIMIT 1",
        )?
        .query_row([sample], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    to.map(|(flow, station)| desk.begin(flow, &station, data, "", 0)).transpose()
}

/// A clock strikes: one capsule goes, and the next one is planned.
fn clock(desk: &mut Desk, at: i64, station: &str, flow: i64) -> Answer<()> {
    plan_clock(desk, flow, station)?;
    let title = time::write(at, desk.memory.east, "ddd D MMM, HH:mm");
    let data = json!({ "at": time::iso(at, desk.memory.east) });
    desk.begin(flow, station, data, &title, 0)?;
    Ok(())
}

pub fn plan_clock(desk: &mut Desk, flow: i64, station: &str) -> Answer<()> {
    let plan: String = desk.tx.query_row(
        "SELECT v.plan FROM versions v JOIN flows f ON f.version = v.id WHERE f.id = ?1",
        [flow],
        |r| r.get(0),
    )?;
    let plan: barid_engine::plan::Plan = serde_json::from_str(&plan)?;
    let cron = plan.stations.iter().find(|s| s.id == station).and_then(|s| s.with.get("cron")).and_then(Value::as_str);
    let next = cron.and_then(|c| Cron::read(c).ok()).and_then(|c| c.next(desk.now, desk.memory.east));
    if let Some(next) = next {
        desk.tx.execute(
            "INSERT INTO coming (at, what, event, about) VALUES (?1, 'cron', ?2, ?3)",
            (next, station, flow.to_string()),
        )?;
    }
    Ok(())
}

fn set_mood(desk: &mut Desk, service: &str, mood: Mood) -> Answer<()> {
    if !SERVICES.iter().any(|s| s.0 == service) {
        return Err(Fault::gone("There is nobody like that in town."));
    }
    let mut all = moods(desk.tx)?;
    all.insert(service.to_owned(), mood);
    put(desk.tx, "moods", &all)?;
    desk.out.news.push(json!({ "what": "town" }));
    Ok(())
}

// ---- for the pages ----------------------------------------------------------------------------------------------------

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/town", get(look).post(mood))
        .route("/api/town/order", post(order))
        .route("/api/clock", post(turn))
}

fn only_practice(pass: &Pass) -> Answer<()> {
    if pass.office.line.practice.load(Ordering::Relaxed) {
        return Ok(());
    }
    Err(Fault::conflict("real", "This office is real. There is no town around it."))
}

async fn look(pass: Pass) -> Answer<Json<Value>> {
    let now = pass.office.now();
    pass.office
        .read(move |c| {
            let moods = moods(c)?;
            let mut services = vec![];
            for (id, name) in SERVICES {
                let (many, bad): (i64, i64) = c
                    .prepare_cached("SELECT count(*), coalesce(sum(status >= 500), 0) FROM asked WHERE service = ?1 AND at > ?2")?
                    .query_row((id, now - DAY), |r| Ok((r.get(0)?, r.get(1)?)))?;
                let mood = moods.get(id).copied().unwrap_or_default();
                services.push(json!({ "id": id, "name": name, "mood": mood, "asked": many, "failed": bad }));
            }
            let mut q = c.prepare("SELECT id, at, run, way, who, subject, text FROM letters WHERE at <= ?1 ORDER BY at DESC, id DESC LIMIT 40")?;
            let letters = q.query_map([now], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "at": r.get::<_, i64>(1)?, "run": r.get::<_, i64>(2)?,
                    "way": r.get::<_, String>(3)?, "who": r.get::<_, String>(4)?, "subject": r.get::<_, String>(5)?,
                    "text": r.get::<_, String>(6)?,
                }))
            })?;
            let letters = letters.collect::<Result<Vec<_>, _>>()?;
            let mut q = c.prepare("SELECT key, run, service, path, times, status, at FROM asked WHERE at <= ?1 ORDER BY at DESC LIMIT 40")?;
            let asked = q.query_map([now], |r| {
                Ok(json!({
                    "key": r.get::<_, String>(0)?, "run": r.get::<_, i64>(1)?, "service": r.get::<_, String>(2)?,
                    "path": r.get::<_, String>(3)?, "times": r.get::<_, i64>(4)?, "status": r.get::<_, i64>(5)?,
                    "at": r.get::<_, i64>(6)?,
                }))
            })?;
            let asked = asked.collect::<Result<Vec<_>, _>>()?;
            Ok(Json(json!({ "services": services, "letters": letters, "asked": asked })))
        })
        .await
}

#[derive(Deserialize)]
struct NewMood {
    service: String,
    mood: Mood,
}

async fn mood(pass: Pass, Json(m): Json<NewMood>) -> Answer<Json<Value>> {
    only_practice(&pass)?;
    pass.only(&[Role::Maker])?;
    pass.office.write(move |desk| set_mood(desk, &m.service, m.mood)).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct MyOrder {
    #[serde(default)]
    name: String,
    total: Option<f64>,
}

/// The visitor buys something.
async fn order(pass: Pass, Json(o): Json<MyOrder>) -> Answer<Json<Value>> {
    only_practice(&pass)?;
    let run = pass
        .office
        .write(move |desk| {
            let (n, mut dice) = number(desk, "order")?;
            let mut data = town::order(&mut dice, n);
            let name = tidy(&o.name, 40);
            if !name.is_empty() {
                data["name"] = name.into();
            }
            if let Some(total) = o.total.filter(|t| (1.0..=100_000.0).contains(t)) {
                data["total"] = json!((total * 100.0).round() / 100.0);
                data["items"] = json!([{ "sku": "GIFT", "name": "Gift box", "many": 1, "price": data["total"] }]);
            }
            let run = bring(desk, "door", data)?;
            run.ok_or_else(|| {
                Fault::conflict("off", "The workflow for orders is switched off, or it is not here any more.")
            })
        })
        .await?;
    Ok(Json(json!({ "run": run })))
}

#[derive(Deserialize)]
struct Turn {
    speed: Option<i64>,
    /// Milliseconds to jump over. What would have happened in them happens at once.
    ahead: Option<i64>,
}

async fn turn(State(app): State<Shared>, pass: Pass, Json(t): Json<Turn>) -> Answer<Json<Clock>> {
    only_practice(&pass)?;
    pass.only(&[Role::Maker])?;
    app.limits.take(format!("clock {}", pass.office.id()), 20.0, 1.0)?;
    let clock = pass
        .office
        .write(move |desk| {
            let set = desk.line.turn(|c| {
                if let Some(s) = t.speed {
                    c.speed = s.clamp(0, 600);
                }
                c.here += t.ahead.unwrap_or(0).clamp(0, DAY);
            });
            put(desk.tx, "clock", &set)?;
            desk.out.news.push(json!({ "what": "clock", "clock": set }));
            Ok(set)
        })
        .await?;
    Ok(Json(clock))
}
