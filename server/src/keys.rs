//! Secrets of an office: keys for a bank, for a messenger. Somebody types them in once, and nobody ever sees them again.

use std::{io::Write, path::Path};

use axum::{
    Json, Router,
    extract::Path as Part,
    routing::{get, put},
};
use barid_engine::{run::Job, words::unseal};
use chacha20poly1305::{
    Key, KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use rand::RngExt;
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    app::Shared,
    door::{Pass, Role},
    fault::{Answer, Fault},
    office::Desk,
};

/// Seals what lies on the disk. The key is in a file of its own, or in the environment, but never in an office's file.
pub struct Cipher(XChaCha20Poly1305);

impl Cipher {
    pub fn open(folder: &Path, given: Option<&str>) -> anyhow::Result<Self> {
        let bytes: [u8; 32] = match given {
            // Whatever length it has, 32 bytes come out.
            Some(text) => blake3::derive_key("barid 1.0 secrets of an office", text.as_bytes()),
            None => {
                let file = folder.join("secret.key");
                match std::fs::read(&file) {
                    Ok(b) => b.try_into().map_err(|_| anyhow::anyhow!("{} is damaged", file.display()))?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        let b: [u8; 32] = rand::rng().random();
                        std::fs::create_dir_all(folder)?;
                        for_nobody_else(&file, &b)?;
                        b
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        };
        Ok(Self(XChaCha20Poly1305::new(&Key::from(bytes))))
    }

    /// `place` belongs to it: a sealed secret that is copied into another office cannot be opened there.
    pub fn seal(&self, place: &str, text: &str) -> Answer<Vec<u8>> {
        let nonce: [u8; 24] = rand::rng().random();
        let payload = Payload { msg: text.as_bytes(), aad: place.as_bytes() };
        let sealed = self.0.encrypt(&XNonce::from(nonce), payload).map_err(|_| anyhow::anyhow!("cannot seal"))?;
        Ok([&nonce[..], &sealed].concat())
    }

    pub fn open_sealed(&self, place: &str, sealed: &[u8]) -> Option<String> {
        let (nonce, rest) = sealed.split_first_chunk::<24>()?;
        let open = self.0.decrypt(&XNonce::from(*nonce), Payload { msg: rest, aad: place.as_bytes() }).ok()?;
        String::from_utf8(open).ok()
    }
}

/// Other people on the same computer cannot read this file.
fn for_nobody_else(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut how = std::fs::OpenOptions::new();
    how.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    how.open(file)?.write_all(bytes)
}

fn place(office: &str, name: &str) -> String {
    format!("{office} {name}")
}

impl Desk<'_> {
    pub fn secret(&self, name: &str) -> Option<String> {
        let sealed: Vec<u8> = self
            .tx
            .prepare_cached("SELECT sealed FROM secrets WHERE name = ?1")
            .ok()?
            .query_row([name], |r| r.get(0))
            .optional()
            .ok()??;
        self.world.cipher.open_sealed(&place(&self.line.id, name), &sealed)
    }

    /// The request with its secrets in place. It exists only in memory, on its way out.
    pub fn unsealed(&self, mut job: Job) -> Answer<Job> {
        let find = |name: &str| self.secret(name);
        let put = |t: &str| unseal(t, &find).map_err(Fault::wrong);
        job.request.url = put(&job.request.url)?;
        for h in &mut job.request.headers {
            h.1 = put(&h.1)?;
        }
        fill(&mut job.request.body, &put)?;
        Ok(job)
    }
}

fn fill(v: &mut Value, put: &dyn Fn(&str) -> Answer<String>) -> Answer<()> {
    match v {
        Value::String(s) => *s = put(s)?,
        Value::Array(all) => all.iter_mut().try_for_each(|x| fill(x, put))?,
        Value::Object(o) => o.values_mut().try_for_each(|x| fill(x, put))?,
        _ => {}
    }
    Ok(())
}

pub fn names(c: &Connection) -> Answer<Vec<String>> {
    let mut q = c.prepare_cached("SELECT name FROM secrets ORDER BY name")?;
    Ok(q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

pub fn routes() -> Router<Shared> {
    Router::new().route("/api/secrets", get(list)).route("/api/secrets/{name}", put(keep).delete(remove))
}

async fn list(pass: Pass) -> Answer<Json<Value>> {
    pass.office
        .read(|c| {
            let mut q = c.prepare("SELECT name, changed FROM secrets ORDER BY name")?;
            let all =
                q.query_map([], |r| Ok(json!({ "name": r.get::<_, String>(0)?, "changed": r.get::<_, i64>(1)? })))?;
            Ok(Json(json!(all.collect::<Result<Vec<_>, _>>()?)))
        })
        .await
}

#[derive(Deserialize)]
struct Text {
    text: String,
}

async fn keep(pass: Pass, Part(name): Part<String>, Json(t): Json<Text>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    let good = name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !good {
        return Err(Fault::wrong("A name has letters, numbers and underscores: BANK_KEY."));
    }
    let text = t.text.trim().to_owned();
    if text.is_empty() || text.len() > 4_000 || text.contains(['\r', '\n']) {
        return Err(Fault::wrong("A secret is one line of text."));
    }
    pass.office
        .write(move |desk| {
            let many: i64 = desk.tx.query_row("SELECT count(*) FROM secrets", [], |r| r.get(0))?;
            if many >= 100 {
                return Err(Fault::conflict("full", "A hundred secrets are enough for one office."));
            }
            let sealed = desk.world.cipher.seal(&place(&desk.line.id, &name), &text)?;
            desk.tx.execute(
                "INSERT INTO secrets (name, sealed, changed) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET sealed = ?2, changed = ?3",
                (&name, sealed, desk.now),
            )?;
            Ok(Json(json!({ "name": name })))
        })
        .await
}

async fn remove(pass: Pass, Part(name): Part<String>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    pass.office
        .write(move |desk| {
            if desk.tx.execute("DELETE FROM secrets WHERE name = ?1", [&name])? == 0 {
                return Err(Fault::gone("There is no secret with this name."));
            }
            Ok(Json(json!({})))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_office_can_open_it() {
        let dir = tempfile::tempdir().unwrap();
        let a = Cipher::open(dir.path(), None).unwrap();
        let sealed = a.seal("one KEY", "s3cret").unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"s3cret"));
        // The key is read from the file the second time.
        let b = Cipher::open(dir.path(), None).unwrap();
        assert_eq!(b.open_sealed("one KEY", &sealed).as_deref(), Some("s3cret"));
        assert_eq!(b.open_sealed("two KEY", &sealed), None);
        assert_eq!(Cipher::open(dir.path(), Some("other")).unwrap().open_sealed("one KEY", &sealed), None);
        assert_eq!(b.open_sealed("one KEY", b"short"), None);
    }
}
