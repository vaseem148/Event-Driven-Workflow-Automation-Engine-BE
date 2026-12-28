//! Requests to the outside. An address that somebody has typed in must not lead back into the house where the server stands.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, mpsc::Sender},
    time::Duration,
};

use barid_engine::run::Reply;
use reqwest::{
    Client, Method, Response, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_TYPE, RETRY_AFTER},
    redirect::Policy,
};
use serde_json::Value;
use tokio::{runtime::Handle, sync::Semaphore};

use crate::{
    keys::Cipher,
    office::{Call, Job},
};

/// What all offices share.
pub struct World {
    http: Client,
    pub cipher: Cipher,
    /// For tests, and for a server that only its owner uses: also addresses in the same house may be asked.
    private: bool,
    lanes: Semaphore,
    handle: Handle,
}

/// Is this an address that anybody in the world could reach?
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public(v4.into());
            }
            let first = v6.segments()[0];
            // Of all the rest only 2000::/3 is in use, and 2002::/16 and 64:ff9b::/96 only wrap an old address.
            first & 0xe000 == 0x2000 && first != 0x2002 && !(first == 0x2001 && v6.segments()[1] < 0x0200)
        }
    }
}

struct Careful {
    private: bool,
}

impl Resolve for Careful {
    fn resolve(&self, name: Name) -> Resolving {
        let private = self.private;
        Box::pin(async move {
            let all = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let good: Vec<SocketAddr> = all.filter(|a| private || public(a.ip())).collect();
            if good.is_empty() {
                return Err(INSIDE.into());
            }
            Ok(Box::new(good.into_iter()) as Addrs)
        })
    }
}

const INSIDE: &str = "This address is inside the house, and nobody from outside may ask there";
/// Bytes of an answer that are read.
const MOST: usize = 512 * 1024;

impl World {
    pub fn new(cipher: Cipher, private: bool) -> anyhow::Result<Self> {
        // It needs nothing but a C compiler, which the database needs as well. Only the first call counts.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = Client::builder()
            .dns_resolver(Arc::new(Careful { private }))
            // Whoever sends us somewhere else could also send us inside.
            .redirect(Policy::none())
            .user_agent("Barid/1.0")
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(16)
            .build()?;
        Ok(Self { http, cipher, private, lanes: Semaphore::new(256), handle: Handle::current() })
    }

    /// Sends a request and brings the answer back to the office. If the office is closed by then, it asks again when it opens.
    pub fn send(self: &Arc<Self>, call: Call, back: Arc<Sender<Job>>) {
        let world = self.clone();
        self.handle.spawn(async move {
            let reply = world.ask(&call.job).await;
            let (run, token, times) = (call.run, call.job.token, call.job.call);
            let _ = back.send(Box::new(move |desk| {
                let done = desk.done(run, token, times, reply).and_then(|()| desk.deliver());
                if let Err(f) = &done {
                    tracing::error!("the answer for run {run} was lost: {}", f.text);
                }
                (done.is_ok(), Box::new(|_| {}))
            }));
        });
    }

    async fn ask(&self, job: &barid_engine::run::Job) -> Reply {
        let Ok(_lane) = self.lanes.acquire().await else { return Reply::Silence("the server is closing".into()) };
        let r = &job.request;
        let Some(url) = Url::parse(&r.url).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        else {
            return Reply::Refused("This is not an address on the web".into());
        };
        let literal = url.host_str().and_then(|h| h.trim_matches(['[', ']']).parse::<IpAddr>().ok());
        if literal.is_some_and(|ip| !self.private && !public(ip)) {
            return Reply::Refused(INSIDE.into());
        }
        let host = url.host_str().unwrap_or_default().to_owned();
        let method = Method::from_bytes(r.method.as_bytes()).unwrap_or(Method::POST);
        let most = Duration::from_millis(u64::try_from(job.most).unwrap_or(20_000));
        let mut request = self.http.request(method, url).timeout(most).header("idempotency-key", &job.key);
        if !r.body.is_null() {
            request = request.header(CONTENT_TYPE, "application/json").body(r.body.to_string());
        }
        for (name, value) in &r.headers {
            request = request.header(name, value);
        }
        let read = async {
            let response = request.send().await?;
            let after = wait(&response);
            Ok((response.status().as_u16(), after, body(response).await?))
        };
        match read.await {
            Ok((status, after, Some(body))) => Reply::Answer { status, body, after },
            Ok((_, _, None)) => Reply::Refused(format!("The answer of {host} is too big to be kept")),
            Err(e) => silence(&e, &host, most),
        }
    }
}

fn silence(e: &reqwest::Error, host: &str, most: Duration) -> Reply {
    let mut why: Option<&dyn std::error::Error> = Some(e);
    while let Some(w) = why {
        if w.to_string().contains(INSIDE) {
            return Reply::Refused(INSIDE.into());
        }
        why = w.source();
    }
    if e.is_timeout() {
        Reply::Silence(format!("no answer from {host} within {} seconds", most.as_secs().max(1)))
    } else if e.is_builder() {
        Reply::Refused("This request cannot be sent. Look at its headers".into())
    } else {
        Reply::Silence(format!("nobody answers at {host}"))
    }
}

/// How long somebody asks us to wait, in milliseconds.
fn wait(r: &Response) -> Option<i64> {
    let text = r.headers().get(RETRY_AFTER)?.to_str().ok()?;
    text.trim().parse::<i64>().ok().filter(|s| (0..=86_400).contains(s)).map(|s| s * 1000)
}

async fn body(mut r: Response) -> reqwest::Result<Option<Value>> {
    let mut all: Vec<u8> = vec![];
    while let Some(part) = r.chunk().await? {
        if all.len() + part.len() > MOST {
            return Ok(None);
        }
        all.extend_from_slice(&part);
    }
    let read = || Value::String(String::from_utf8_lossy(&all).trim().to_owned());
    Ok(Some(if all.is_empty() { Value::Null } else { serde_json::from_slice(&all).unwrap_or_else(|_| read()) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_outside() {
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111", "::ffff:8.8.8.8", "172.32.0.1", "100.128.0.1"] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:0:1::1",
            "198.18.0.1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
    }
}
