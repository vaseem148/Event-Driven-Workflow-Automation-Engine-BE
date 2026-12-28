//! Who may come in. There are no user names: an office has devices, and every device has a job.

use std::sync::{Arc, OnceLock};

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Json, Router,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    routing::{delete, get, post},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::SocketAddr;

use crate::{
    app::{ID, Shared, address, seconds, secret, tidy},
    fault::{Answer, Fault},
    office::{Office, settings},
};

/// What a device is for. The owner's can do everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    /// Changes workflows, and looks after what is on its way.
    Maker,
    /// Sees everything and answers questions.
    Watcher,
}

impl Role {
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "owner" => Some(Self::Owner),
            "maker" => Some(Self::Maker),
            "watcher" => Some(Self::Watcher),
            _ => None,
        }
    }
}

fn hash(key: &str) -> blake3::Hash {
    blake3::hash(key.as_bytes())
}

/// Writes down a new device and gives its key. Only the hash of it stays here.
pub fn add(c: &Connection, office: &str, name: &str, role: &str) -> Answer<String> {
    let key = format!("{office}{}", secret(32));
    c.execute(
        "INSERT INTO devices (name, role, key, since) VALUES (?1, ?2, ?3, ?4)",
        (name, role, hash(&key).as_bytes(), seconds()),
    )?;
    Ok(key)
}

/// A device of an office, with the only file it can see.
pub struct Pass {
    pub office: Arc<Office>,
    pub device: i64,
    pub name: String,
    pub role: Role,
}

impl Pass {
    /// Lets only these through. The owner always may.
    pub fn only(&self, roles: &[Role]) -> Answer<()> {
        if self.role == Role::Owner || roles.contains(&self.role) {
            return Ok(());
        }
        Err(Fault::new(StatusCode::FORBIDDEN, "role", "This device may only look. The owner can change that."))
    }
}

fn key_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

impl FromRequestParts<Shared> for Pass {
    type Rejection = Fault;

    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, Fault> {
        let key = key_of(&parts.headers).ok_or_else(Fault::stranger)?.to_owned();
        app.on_disk(move |app| {
            let office = app.office(key.get(..ID).unwrap_or_default())?;
            let found = office.read_now(|c| {
                let mut q = c.prepare_cached("SELECT id, name, role FROM devices WHERE key = ?1")?;
                let row = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?));
                Ok(q.query_row([hash(&key).as_bytes()], row).optional()?)
            })?;
            let (device, name, role) = found.ok_or_else(Fault::stranger)?;
            app.limits.take(format!("{} {device}", office.id()), 240.0, 0.05)?;
            office.touch();
            Ok(Self { office, device, name, role: Role::named(&role).ok_or_else(Fault::stranger)? })
        })
        .await
    }
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/offices", post(found))
        .route("/api/in", post(sign_in))
        .route("/api/owner", post(own))
        .route("/api/devices", get(devices).post(invite))
        .route("/api/devices/{id}", delete(remove))
        .route("/api/claim", post(claim))
}

#[derive(Deserialize)]
struct Found {
    name: String,
}

async fn found(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(f): Json<Found>,
) -> Answer<Json<Value>> {
    app.limits.take(format!("found {}", address(&app, &headers, peer)), 12.0, 300.0)?;
    app.on_disk(move |app| {
        let (office, key) = app.found(&f.name)?;
        Ok(Json(json!({ "key": key, "id": office.id() })))
    })
    .await
}

#[derive(Deserialize)]
struct Login {
    email: String,
    password: String,
}

impl Login {
    fn email(&self) -> Answer<String> {
        let e = self.email.trim().to_lowercase();
        let good = e.len() <= 120
            && e.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !b.ends_with('.'))
            && !e.contains(char::is_whitespace);
        if good { Ok(e) } else { Err(Fault::wrong("This does not look like an e-mail address.")) }
    }
}

async fn sign_in(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(l): Json<Login>,
) -> Answer<Json<Value>> {
    let email = l.email()?;
    app.limits.take(format!("in {}", address(&app, &headers, peer)), 10.0, 30.0)?;
    app.limits.take(format!("in {email}"), 10.0, 60.0)?;
    app.on_disk(move |app| {
        let (known, all) = app.register.with(|c| {
            let known: Option<String> =
                c.query_row("SELECT password FROM owners WHERE email = ?1", [&email], |r| r.get(0)).optional()?;
            let mut q = c.prepare("SELECT id, name FROM offices WHERE owner = ?1 ORDER BY since")?;
            let all = q.query_map([&email], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok((known, all.collect::<Result<Vec<_>, _>>()?))
        })?;
        // It takes the same time whether the address is known or not.
        static NOBODY: OnceLock<String> = OnceLock::new();
        let nobody = NOBODY.get_or_init(|| {
            Argon2::default().hash_password(secret(20).as_bytes()).map(|h| h.to_string()).unwrap_or_default()
        });
        let kept = PasswordHash::new(known.as_deref().unwrap_or(nobody)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let right = Argon2::default().verify_password(l.password.as_bytes(), &kept).is_ok() && known.is_some();
        if !right || all.is_empty() {
            return Err(Fault::new(StatusCode::UNAUTHORIZED, "password", "The address or the password is wrong."));
        }
        let mut keys = vec![];
        for (id, name) in all {
            let mine = id.clone();
            let key = app.office(&id)?.write_now(move |desk| add(desk.tx, &mine, "Signed in", "owner"))?;
            keys.push(json!({ "id": id, "name": name, "key": key }));
        }
        Ok(Json(json!({ "offices": keys })))
    })
    .await
}

/// Gives the office an owner, who can then come in from any device.
async fn own(State(app): State<Shared>, pass: Pass, Json(l): Json<Login>) -> Answer<Json<Value>> {
    pass.only(&[])?;
    let email = l.email()?;
    if l.password.chars().count() < 10 {
        return Err(Fault::wrong("Please take a password of ten characters or more."));
    }
    app.on_disk(move |app| {
        let hashed = Argon2::default().hash_password(l.password.as_bytes()).map_err(|e| anyhow::anyhow!("{e}"))?;
        app.register.with(|tx| {
            let there: Option<String> =
                tx.query_row("SELECT password FROM owners WHERE email = ?1", [&email], |r| r.get(0)).optional()?;
            let mine: Option<String> = tx
                .query_row("SELECT owner FROM offices WHERE id = ?1", [pass.office.id()], |r| r.get(0))
                .optional()?
                .flatten();
            // Whoever knows only the address must not be able to put a new password on it.
            if let Some(kept) = there.filter(|_| mine.as_deref() != Some(&email)) {
                let kept = PasswordHash::new(&kept).map_err(|e| anyhow::anyhow!("{e}"))?;
                if Argon2::default().verify_password(l.password.as_bytes(), &kept).is_err() {
                    let text = "This address has an office already, with another password.";
                    return Err(Fault::conflict("taken", text));
                }
            }
            tx.execute(
                "INSERT INTO owners (email, password, since) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET password = ?2",
                (&email, hashed.to_string(), seconds()),
            )?;
            tx.execute("UPDATE offices SET owner = ?2 WHERE id = ?1", (pass.office.id(), &email))?;
            tx.execute(
                "DELETE FROM owners WHERE NOT EXISTS (SELECT 1 FROM offices WHERE owner = owners.email)",
                [],
            )?;
            Ok(())
        })?;
        Ok(Json(json!({ "email": email })))
    })
    .await
}

async fn devices(pass: Pass) -> Answer<Json<Value>> {
    pass.only(&[])?;
    let me = pass.device;
    pass.office
        .read(move |c| {
            let mut q = c.prepare("SELECT id, name, role FROM devices ORDER BY id")?;
            let all = q.query_map([], |r| {
                let id: i64 = r.get(0)?;
                Ok(json!({ "id": id, "name": r.get::<_, String>(1)?, "role": r.get::<_, String>(2)?, "me": id == me }))
            })?;
            Ok(Json(json!(all.collect::<Result<Vec<_>, _>>()?)))
        })
        .await
}

#[derive(Deserialize)]
struct Invite {
    name: String,
    role: String,
}

/// A code for another device. It is good for ten minutes and for one device.
async fn invite(pass: Pass, Json(i): Json<Invite>) -> Answer<Json<Value>> {
    pass.only(&[])?;
    let role = Role::named(&i.role).ok_or_else(|| Fault::wrong("There is no such job."))?;
    let name = tidy(&i.name, 30);
    let name = if name.is_empty() { format!("{role:?}") } else { name };
    pass.office
        .write(move |desk| {
            let code = format!("{}{}", desk.line.id, secret(12));
            let now = seconds();
            desk.tx.execute("DELETE FROM invites WHERE until < ?1", [now])?;
            desk.tx.execute(
                "INSERT INTO invites (code, name, role, until) VALUES (?1, ?2, ?3, ?4)",
                (hash(&code).as_bytes(), &name, &i.role, now + 600),
            )?;
            Ok(Json(json!({ "code": code, "name": name })))
        })
        .await
}

#[derive(Deserialize)]
struct Claim {
    code: String,
}

async fn claim(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(c): Json<Claim>,
) -> Answer<Json<Value>> {
    app.limits.take(format!("claim {}", address(&app, &headers, peer)), 20.0, 20.0)?;
    app.on_disk(move |app| {
        let code = c.code.trim();
        let old = || Fault::new(StatusCode::GONE, "old", "This code has been used or is too old. Ask for a new one.");
        let office = app.office(code.get(..ID).unwrap_or_default()).map_err(|_| old())?;
        office.touch();
        let code = code.to_owned();
        let (key, role, name) = office.write_now(move |desk| {
            let found: Option<(String, String)> = desk
                .tx
                .query_row(
                    "DELETE FROM invites WHERE code = ?1 AND until >= ?2 RETURNING name, role",
                    (hash(&code).as_bytes(), seconds()),
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let (name, role) = found.ok_or_else(old)?;
            desk.out.news.push(json!({ "what": "devices" }));
            Ok((add(desk.tx, &desk.line.id, &name, &role)?, role, settings(desk.tx)?.name))
        })?;
        Ok(Json(json!({ "key": key, "role": role, "name": name, "id": office.id() })))
    })
    .await
}

async fn remove(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    pass.only(&[])?;
    if id == pass.device {
        return Err(Fault::conflict("me", "You are holding this device. Take it away from another one."));
    }
    pass.office
        .write(move |desk| {
            if desk.tx.execute("DELETE FROM devices WHERE id = ?1", [id])? == 0 {
                return Err(Fault::gone("This device is not here any more."));
            }
            desk.out.news.push(json!({ "what": "devices" }));
            Ok(Json(json!({})))
        })
        .await
}
