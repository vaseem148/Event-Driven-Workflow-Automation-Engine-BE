//! Workflows: a draft that somebody works on, versions that never change, and what stands at which station.

use axum::{
    Json, Router,
    extract::Path,
    routing::{get, post},
};
use barid_engine::{SAMPLES, plan::Plan, time::DAY};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    app::{secret, tidy},
    door::{Pass, Role},
    fault::{Answer, Fault},
    office::Desk,
    town::plan_clock,
};

pub fn routes() -> Router<crate::app::Shared> {
    Router::new()
        .route("/api/flows", get(list).post(make))
        .route("/api/flows/{id}", get(one).put(save).delete(remove))
        .route("/api/flows/{id}/here", get(board))
        .route("/api/flows/{id}/publish", post(publish))
        .route("/api/flows/{id}/switch", post(switch))
        .route("/api/flows/{id}/send", post(send))
        .route("/api/flows/{id}/versions", get(versions))
        .route("/api/flows/{id}/versions/{number}", get(version))
        .route("/api/samples", get(samples))
}

/// Workflows that one office may have.
const MOST: i64 = 100;
/// Colours that a capsule can have.
const COLOURS: i64 = 6;

impl Desk<'_> {
    pub fn add_flow(&mut self, name: &str, sample: &str, plan: &Plan) -> Answer<i64> {
        let (many, last): (i64, i64) =
            self.tx
                .query_row("SELECT count(*), coalesce(max(id), 0) FROM flows", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if many >= MOST {
            return Err(Fault::conflict("full", "A hundred workflows are enough for one office."));
        }
        self.tx.execute(
            "INSERT INTO flows (name, colour, sample, draft, since, changed) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            (name, last % COLOURS, sample, serde_json::to_string(plan)?, self.now),
        )?;
        Ok(self.tx.last_insert_rowid())
    }

    /// The draft becomes a version. Capsules that are on their way stay on the version with which they came in.
    pub fn publish(&mut self, id: i64, who: &str) -> Answer<i64> {
        let row: Option<(String, Option<String>, Option<i64>)> = self
            .tx
            .query_row(
                "SELECT f.draft, v.plan, v.number FROM flows f LEFT JOIN versions v ON v.id = f.version WHERE f.id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (draft, before, number) = row.ok_or_else(no_flow)?;
        if let Some(n) = number.filter(|_| before.as_ref() == Some(&draft)) {
            self.set_live(id, true)?;
            return Ok(n);
        }
        let plan: Plan = serde_json::from_str(&draft)?;
        let hard: Vec<_> = plan.build().1.into_iter().filter(|p| p.hard).collect();
        if let Some(first) = hard.first() {
            let name =
                plan.stations.iter().find(|s| s.id == first.station).map_or("This workflow", |s| s.name.as_str());
            let more = if hard.len() > 1 { format!(" And {} more.", hard.len() - 1) } else { String::new() };
            let text = format!("{name}: {}{more}", first.text);
            return Err(Fault::new(axum::http::StatusCode::UNPROCESSABLE_ENTITY, "problems", text));
        }
        let number = number.unwrap_or(0) + 1;
        self.tx.execute(
            "INSERT INTO versions (flow, number, plan, at, who) VALUES (?1, ?2, ?3, ?4, ?5)",
            (id, number, &draft, self.now, who),
        )?;
        let version = self.tx.last_insert_rowid();
        self.tx.execute("UPDATE flows SET version = ?2 WHERE id = ?1", (id, version))?;
        // An address stays the same as long as its station is there: somebody has written it into another program.
        let hooks: Vec<&str> = plan.stations.iter().filter(|s| s.kind == "hook").map(|s| s.id.as_str()).collect();
        for station in &hooks {
            let code = format!("{}{}", self.line.id, secret(16));
            self.tx.execute(
                "INSERT INTO hooks (code, flow, station) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
                (code, id, station),
            )?;
        }
        self.tx.execute(
            "DELETE FROM hooks WHERE flow = ?1 AND station NOT IN (SELECT value FROM json_each(?2))",
            (id, serde_json::to_string(&hooks)?),
        )?;
        self.tx.execute("DELETE FROM ears WHERE flow = ?1", [id])?;
        for s in plan.stations.iter().filter(|s| s.kind == "heard") {
            let event = s.with.get("event").and_then(Value::as_str).unwrap_or_default().trim();
            self.tx
                .execute("INSERT OR IGNORE INTO ears (event, flow, station) VALUES (?1, ?2, ?3)", (event, id, &s.id))?;
        }
        self.set_live(id, true)?;
        Ok(number)
    }

    /// Switched off, nothing comes in any more. What is on its way arrives.
    pub fn set_live(&mut self, id: i64, live: bool) -> Answer<()> {
        let (version, was): (Option<i64>, bool) = self
            .tx
            .query_row("SELECT version, live FROM flows WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(no_flow)?;
        if live && version.is_none() {
            return Err(Fault::conflict("draft", "Publish it first. Then it can be switched on."));
        }
        self.tx.execute("UPDATE flows SET live = ?2 WHERE id = ?1", (id, live))?;
        let clocks: Vec<String> = if live {
            let plan: String = self.tx.query_row("SELECT plan FROM versions WHERE id = ?1", [version], |r| r.get(0))?;
            let plan: Plan = serde_json::from_str(&plan)?;
            plan.stations.into_iter().filter(|s| s.kind == "clock").map(|s| s.id).collect()
        } else {
            vec![]
        };
        self.tx.execute("DELETE FROM coming WHERE what = 'cron' AND about = ?1", [id.to_string()])?;
        clocks.iter().try_for_each(|s| plan_clock(self, id, s))?;
        tracing::debug!("{}: workflow {id} is {live}, it was {was}", self.line.id);
        self.out.news.push(json!({ "what": "flow", "flow": id }));
        Ok(())
    }
}

fn no_flow() -> Fault {
    Fault::gone("This workflow is not here any more.")
}

/// Only what a small map of it needs.
fn sketch(plan: &str) -> Answer<Value> {
    let plan: Plan = serde_json::from_str(plan)?;
    let stations: Vec<Value> = plan
        .stations
        .iter()
        .map(|s| json!({ "id": s.id, "kind": s.kind, "name": s.name, "x": s.x, "y": s.y, "outs": s.outs() }))
        .collect();
    Ok(json!({ "stations": stations, "tubes": plan.tubes }))
}

async fn list(pass: Pass) -> Answer<Json<Value>> {
    let now = pass.office.now();
    pass.office
        .read(move |c| {
            let mut q = c.prepare(
                "SELECT f.id, f.name, f.colour, f.live, v.number, f.draft, v.plan IS NOT NULL AND v.plan <> f.draft, f.sample,
                        (SELECT count(*) FROM runs r WHERE r.flow = f.id AND r.status = 'moving'),
                        (SELECT count(*) FROM runs r WHERE r.flow = f.id AND r.status = 'waiting'),
                        (SELECT count(*) FROM tokens t WHERE t.flow = f.id AND t.doing = 'dead'),
                        (SELECT count(*) FROM runs r WHERE r.flow = f.id AND r.begun > ?1),
                        (SELECT min(at) FROM coming WHERE what = 'cron' AND about = CAST(f.id AS TEXT))
                 FROM flows f LEFT JOIN versions v ON v.id = f.version ORDER BY f.id",
            )?;
            let mut rows = q.query([now - DAY])?;
            let mut all = vec![];
            while let Some(r) = rows.next()? {
                all.push(json!({
                    "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "colour": r.get::<_, i64>(2)?,
                    "live": r.get::<_, bool>(3)?, "version": r.get::<_, Option<i64>>(4)?,
                    "plan": sketch(r.get_ref(5)?.as_str()?)?, "changed": r.get::<_, bool>(6)?,
                    "sample": r.get::<_, String>(7)?, "moving": r.get::<_, i64>(8)?, "waiting": r.get::<_, i64>(9)?,
                    "dead": r.get::<_, i64>(10)?, "today": r.get::<_, i64>(11)?, "next": r.get::<_, Option<i64>>(12)?,
                }));
            }
            Ok(Json(json!(all)))
        })
        .await
}

async fn samples(_: Pass) -> Json<Value> {
    let all: Vec<Value> = SAMPLES
        .iter()
        .map(|(id, name, about, plan)| json!({ "id": id, "name": name, "about": about, "plan": sketch(plan).unwrap_or_default() }))
        .collect();
    Json(json!(all))
}

#[derive(Deserialize)]
struct New {
    #[serde(default)]
    name: String,
    /// Begin with one of the samples, or with a plan from somewhere else.
    #[serde(default)]
    sample: String,
    plan: Option<Plan>,
}

fn named(name: &str, usual: &str) -> String {
    let name = tidy(name, 60);
    if name.is_empty() { usual.to_owned() } else { name }
}

/// What somebody has sent must be readable, and must stay readable.
fn sound(plan: &Plan) -> Answer<()> {
    let text = |t: &str| t.len() <= 200;
    let good = plan.stations.len() <= 200
        && plan.tubes.len() <= 600
        && plan.stations.iter().all(|s| {
            text(&s.id) && text(&s.kind) && text(&s.key) && text(&s.name) && s.x.abs() < 5_000 && s.y.abs() < 5_000
        })
        && plan.tubes.iter().all(|t| text(&t.from) && text(&t.out) && text(&t.to));
    if good && serde_json::to_string(plan)?.len() <= 400_000 {
        return Ok(());
    }
    Err(Fault::wrong("This is too big for one workflow."))
}

async fn make(pass: Pass, Json(n): Json<New>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    let sample = SAMPLES.iter().find(|s| s.0 == n.sample);
    let plan = match (n.plan, sample) {
        (Some(p), _) => p,
        (None, Some(s)) => serde_json::from_str(s.3)?,
        (None, None) => Plan::default(),
    };
    sound(&plan)?;
    let name = named(&n.name, sample.map_or("A new workflow", |s| s.1));
    let id = pass.office.write(move |desk| desk.add_flow(&name, sample.map_or("", |s| s.0), &plan)).await?;
    Ok(Json(json!({ "id": id })))
}

fn here(c: &Connection, id: i64) -> Answer<Value> {
    let mut q = c.prepare_cached(
        "SELECT station, doing, count(*), min(wake) FROM tokens WHERE flow = ?1 GROUP BY station, doing",
    )?;
    let all = q.query_map([id], |r| {
        Ok(json!({
            "station": r.get::<_, String>(0)?, "doing": r.get::<_, String>(1)?, "many": r.get::<_, i64>(2)?,
            "wake": r.get::<_, Option<i64>>(3)?,
        }))
    })?;
    Ok(json!(all.collect::<Result<Vec<_>, _>>()?))
}

fn passed(c: &Connection, id: i64) -> Answer<Value> {
    let mut q = c.prepare_cached("SELECT station, out, many FROM passed WHERE flow = ?1")?;
    let all =
        q.query_map([id], |r| Ok(json!([r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?])))?;
    Ok(all.collect::<Result<Vec<_>, _>>()?.into())
}

fn today(c: &Connection, id: i64, now: i64) -> Answer<i64> {
    let sql = "SELECT count(*) FROM runs WHERE flow = ?1 AND begun > ?2";
    Ok(c.prepare_cached(sql)?.query_row((id, now - DAY), |r| r.get(0))?)
}

/// Only what changes while somebody watches.
async fn board(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    let now = pass.office.now();
    pass.office
        .read(move |c| Ok(Json(json!({ "here": here(c, id)?, "passed": passed(c, id)?, "today": today(c, id, now)? }))))
        .await
}

async fn one(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    let now = pass.office.now();
    // Whoever knows the address of a letter box can put something in.
    let looks = pass.role == Role::Watcher;
    pass.office
        .read(move |c| {
            let row = c
                .query_row(
                    "SELECT f.name, f.colour, f.live, f.draft, f.rev, v.number, v.plan, f.sample, v.at, v.who
                     FROM flows f LEFT JOIN versions v ON v.id = f.version WHERE f.id = ?1",
                    [id],
                    |r| {
                        let head = json!({
                            "id": id, "name": r.get::<_, String>(0)?, "colour": r.get::<_, i64>(1)?,
                            "live": r.get::<_, bool>(2)?, "rev": r.get::<_, i64>(4)?, "version": r.get::<_, Option<i64>>(5)?,
                            "sample": r.get::<_, String>(7)?, "published": r.get::<_, Option<i64>>(8)?,
                            "who": r.get::<_, Option<String>>(9)?,
                        });
                        Ok((head, r.get::<_, String>(3)?, r.get::<_, Option<String>>(6)?))
                    },
                )
                .optional()?;
            let (mut head, draft, plan) = row.ok_or_else(no_flow)?;
            let mut q = c.prepare("SELECT station, code FROM hooks WHERE flow = ?1")?;
            let hooks = q.query_map([id], |r| Ok(json!([r.get::<_, String>(0)?, r.get::<_, String>(1)?])))?;
            let hooks = if looks { vec![] } else { hooks.collect::<Result<Vec<_>, _>>()? };
            let mut q = c.prepare("SELECT event, at FROM coming WHERE what = 'cron' AND about = ?1")?;
            let clocks = q.query_map([id.to_string()], |r| Ok(json!([r.get::<_, String>(0)?, r.get::<_, i64>(1)?])))?;
            let clocks = clocks.collect::<Result<Vec<_>, _>>()?;
            if let Value::Object(o) = &mut head {
                o.insert("draft".into(), serde_json::from_str(&draft)?);
                o.insert("plan".into(), plan.map(|p| serde_json::from_str(&p)).transpose()?.unwrap_or_default());
                o.insert("here".into(), here(c, id)?);
                o.insert("passed".into(), passed(c, id)?);
                o.insert("hooks".into(), hooks.into());
                o.insert("clocks".into(), clocks.into());
                o.insert("today".into(), today(c, id, now)?.into());
                o.insert("secrets".into(), json!(crate::keys::names(c)?));
            }
            Ok(Json(head))
        })
        .await
}

#[derive(Deserialize)]
struct Save {
    name: Option<String>,
    plan: Option<Plan>,
    /// The number of the draft that was changed. If somebody else has saved in between, it is a higher one now.
    rev: i64,
}

async fn save(pass: Pass, Path(id): Path<i64>, Json(s): Json<Save>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    if let Some(p) = &s.plan {
        sound(p)?;
    }
    let device = pass.device;
    pass.office
        .write(move |desk| {
            let (rev, name): (i64, String) = desk
                .tx
                .query_row("SELECT rev, name FROM flows WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .ok_or_else(no_flow)?;
            if rev != s.rev {
                return Err(Fault::conflict("rev", "Somebody else has changed this workflow in the meantime."));
            }
            let name = s.name.map_or(name.clone(), |n| named(&n, &name));
            desk.tx.execute(
                "UPDATE flows SET name = ?2, draft = coalesce(?3, draft), rev = rev + 1, changed = ?4 WHERE id = ?1",
                (id, name, s.plan.map(|p| serde_json::to_string(&p)).transpose()?, desk.now),
            )?;
            desk.out.news.push(json!({ "what": "draft", "flow": id, "rev": rev + 1, "by": device }));
            Ok(Json(json!({ "rev": rev + 1 })))
        })
        .await
}

async fn publish(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    let who = pass.name.clone();
    let number = pass.office.write(move |desk| desk.publish(id, &who)).await?;
    Ok(Json(json!({ "version": number })))
}

#[derive(Deserialize)]
struct Switch {
    on: bool,
}

async fn switch(pass: Pass, Path(id): Path<i64>, Json(s): Json<Switch>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    pass.office.write(move |desk| desk.set_live(id, s.on)).await?;
    Ok(Json(json!({})))
}

async fn remove(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    pass.office
        .write(move |desk| {
            desk.tx.execute("DELETE FROM coming WHERE what = 'cron' AND about = ?1", [id.to_string()])?;
            if desk.tx.execute("DELETE FROM flows WHERE id = ?1", [id])? == 0 {
                return Err(no_flow());
            }
            desk.memory.forget_all();
            desk.out.news.push(json!({ "what": "flow", "flow": id }));
            Ok(Json(json!({})))
        })
        .await
}

#[derive(Deserialize)]
struct Send {
    station: Option<String>,
    #[serde(default)]
    data: Value,
}

/// Somebody puts a capsule in by hand.
async fn send(pass: Pass, Path(id): Path<i64>, Json(s): Json<Send>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    let run = pass
        .office
        .write(move |desk| {
            let plan: Option<String> = desk
                .tx
                .query_row(
                    "SELECT v.plan FROM flows f JOIN versions v ON v.id = f.version WHERE f.id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            let plan: Plan = serde_json::from_str(
                &plan.ok_or_else(|| Fault::conflict("draft", "This workflow has not been published yet."))?,
            )?;
            let start = plan
                .stations
                .iter()
                .filter(|x| barid_engine::plan::STARTS.contains(&x.kind.as_str()))
                .find(|x| s.station.as_ref().is_none_or(|w| *w == x.id))
                .ok_or_else(|| Fault::gone("This start is not in the published workflow."))?;
            desk.begin(id, &start.id, s.data, "", 0)
        })
        .await?;
    Ok(Json(json!({ "run": run })))
}

async fn versions(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    pass.office
        .read(move |c| {
            let mut q = c.prepare(
                "SELECT v.number, v.at, v.who, (SELECT count(*) FROM runs r WHERE r.version = v.id AND r.status IN ('moving', 'waiting', 'dead'))
                 FROM versions v WHERE v.flow = ?1 ORDER BY v.number DESC LIMIT 50",
            )?;
            let all = q.query_map([id], |r| {
                Ok(json!({
                    "number": r.get::<_, i64>(0)?, "at": r.get::<_, i64>(1)?, "who": r.get::<_, String>(2)?,
                    "open": r.get::<_, i64>(3)?,
                }))
            })?;
            Ok(Json(json!(all.collect::<Result<Vec<_>, _>>()?)))
        })
        .await
}

async fn version(pass: Pass, Path((id, number)): Path<(i64, i64)>) -> Answer<Json<Value>> {
    pass.office
        .read(move |c| {
            let plan: Option<String> = c
                .query_row("SELECT plan FROM versions WHERE flow = ?1 AND number = ?2", (id, number), |r| r.get(0))
                .optional()?;
            Ok(Json(serde_json::from_str(&plan.ok_or_else(|| Fault::gone("There is no such version."))?)?))
        })
        .await
}
