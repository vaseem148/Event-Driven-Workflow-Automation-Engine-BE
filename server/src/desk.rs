//! The office itself: its name and its time, everything in one file to take away, and the step from practice to real.

use std::sync::atomic::Ordering;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderValue, header},
    response::IntoResponse,
    routing::{get, post},
};
use barid_engine::time::DAY;
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    app::{Shared, tidy},
    door::Pass,
    fault::{Answer, Fault},
    office::{Clock, Desk, put, settings},
};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/office", get(look).patch(change).delete(close))
        .route("/api/real", post(real))
        .route("/api/export", get(export))
}

fn many(c: &Connection, sql: &str) -> Answer<i64> {
    Ok(c.prepare_cached(sql)?.query_row([], |r| r.get(0))?)
}

/// What every page needs to know.
async fn look(State(app): State<Shared>, pass: Pass) -> Answer<Json<Value>> {
    let (id, role, device) = (pass.office.id().to_owned(), pass.role, pass.name.clone());
    let (clock, now) = (pass.office.line.clock(), pass.office.now());
    app.on_disk(move |app| {
        let owner: Option<String> = app.register.with(|tx| {
            Ok(tx.query_row("SELECT owner FROM offices WHERE id = ?1", [&id], |r| r.get(0)).optional()?.flatten())
        })?;
        pass.office.read_now(|c| {
            let s = settings(c)?;
            let day = now - DAY;
            Ok(Json(json!({
                "id": id, "name": s.name, "east": s.east, "practice": s.practice, "keep": s.keep, "owner": owner,
                "role": role, "device": device, "clock": { "real": clock.real, "here": now, "speed": clock.speed },
                "now": now, "today": c.prepare_cached("SELECT count(*) FROM runs WHERE begun > ?1")?
                    .query_row([day], |r| r.get::<_, i64>(0))?,
                "moving": many(c, "SELECT count(*) FROM runs WHERE status = 'moving'")?,
                "waiting": many(c, "SELECT count(*) FROM runs WHERE status = 'waiting'")?,
                "dead": many(c, "SELECT count(*) FROM tokens WHERE doing = 'dead'")?,
                "questions": many(c, "SELECT count(*) FROM questions WHERE state = 'open'")?,
            })))
        })
    })
    .await
}

#[derive(Deserialize)]
struct Change {
    name: Option<String>,
    east: Option<i32>,
    keep: Option<i64>,
}

async fn change(State(app): State<Shared>, pass: Pass, Json(n): Json<Change>) -> Answer<Json<Value>> {
    pass.only(&[])?;
    let id = pass.office.id().to_owned();
    let name = pass
        .office
        .write(move |desk| {
            let mut s = settings(desk.tx)?;
            if let Some(n) = n.name {
                s.name = tidy(&n, 40);
                if s.name.chars().count() < 2 {
                    return Err(Fault::wrong("An office needs a name."));
                }
            }
            if let Some(e) = n.east {
                if !(-720..=840).contains(&e) {
                    return Err(Fault::wrong("There is no such time zone."));
                }
                s.east = e;
            }
            s.keep = n.keep.unwrap_or(s.keep).clamp(1, 3_650);
            put(desk.tx, "office", &s)?;
            if desk.memory.east != s.east {
                desk.memory.east = s.east;
                desk.plan_clocks()?;
            }
            desk.out.news.push(json!({ "what": "office" }));
            Ok(s.name)
        })
        .await?;
    app.on_disk(move |app| {
        app.register.with(|tx| Ok(tx.execute("UPDATE offices SET name = ?2 WHERE id = ?1", (&id, &name))?))
    })
    .await?;
    Ok(Json(json!({})))
}

impl Desk<'_> {
    /// All clocks again, because the time has changed.
    fn plan_clocks(&mut self) -> Answer<()> {
        let mut q = self.tx.prepare("SELECT id FROM flows WHERE live = 1 AND version IS NOT NULL")?;
        let all: Vec<i64> = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        all.into_iter().try_for_each(|id| self.set_live(id, true))
    }

    /// Forgets what has ended long ago.
    pub fn tidy_up(&mut self) -> Answer<usize> {
        let old = self.now - settings(self.tx)?.keep * DAY;
        let gone = self.tx.execute(
            "DELETE FROM runs WHERE id IN (SELECT id FROM runs WHERE status IN ('done', 'stopped') AND changed < ?1 LIMIT 2000)",
            [old],
        )?;
        for sql in [
            "DELETE FROM events WHERE at < ?1",
            "DELETE FROM once WHERE at < ?1",
            "DELETE FROM asked WHERE at < ?1",
            "DELETE FROM letters WHERE at < ?1",
        ] {
            self.tx.execute(sql, [old])?;
        }
        self.tx.execute("DELETE FROM gates WHERE at < ?1", [self.now - 31 * DAY])?;
        Ok(gone)
    }
}

/// The workflows stay, everything that was made up goes, and from now on it is really now.
async fn real(State(app): State<Shared>, pass: Pass) -> Answer<Json<Value>> {
    pass.only(&[])?;
    if !pass.office.line.practice.load(Ordering::Relaxed) {
        return Err(Fault::conflict("real", "This office is real already."));
    }
    let id = pass.office.id().to_owned();
    app.on_disk(move |app| {
        app.register.with(|tx| {
            let done = tx.execute("UPDATE offices SET practice = 0 WHERE id = ?1 AND owner IS NOT NULL", [&id])?;
            if done == 0 {
                return Err(Fault::conflict("owner", "It needs an owner first, so that you can come back to it."));
            }
            Ok(())
        })
    })
    .await?;
    let line = pass.office.line.clone();
    pass.office
        .write(move |desk| {
            for table in ["runs", "coming", "events", "once", "asked", "letters", "gates", "passed"] {
                desk.tx.execute(&format!("DELETE FROM {table}"), [])?;
            }
            let mut s = settings(desk.tx)?;
            s.practice = false;
            put(desk.tx, "office", &s)?;
            line.practice.store(false, Ordering::Relaxed);
            let clock = line.turn(|c| *c = Clock { real: 0, here: 0, speed: 1 });
            put(desk.tx, "clock", &clock)?;
            desk.memory.start_again();
            desk.now = line.now();
            desk.plan_clocks()?;
            desk.out.news.push(json!({ "what": "office" }));
            Ok(Json(json!({})))
        })
        .await
}

/// Every workflow, so that it can be kept somewhere else and brought back.
async fn export(pass: Pass) -> Answer<impl IntoResponse> {
    pass.only(&[])?;
    let all = pass
        .office
        .read(|c| {
            let mut q = c.prepare("SELECT name, draft FROM flows ORDER BY id")?;
            let mut rows = q.query([])?;
            let mut all = vec![];
            while let Some(r) = rows.next()? {
                let plan: Value = serde_json::from_str(r.get_ref(1)?.as_str()?)?;
                all.push(json!({ "name": r.get::<_, String>(0)?, "plan": plan }));
            }
            Ok(json!({ "office": settings(c)?.name, "workflows": all }))
        })
        .await?;
    let name = HeaderValue::from_static("attachment; filename=\"barid.json\"");
    Ok(([(header::CONTENT_DISPOSITION, name)], Json(all)))
}

async fn close(State(app): State<Shared>, pass: Pass) -> Answer<Json<Value>> {
    pass.only(&[])?;
    let id = pass.office.id().to_owned();
    drop(pass);
    app.on_disk(move |app| app.close(&id)).await?;
    Ok(Json(json!({})))
}
