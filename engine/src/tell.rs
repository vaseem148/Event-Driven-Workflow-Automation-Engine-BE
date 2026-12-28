//! Messages. Each way of sending one is a request to somebody's API, and so it is tried again like every other request.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::words::SECRET;

/// A request before it leaves the house. Secrets are still marks in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Value,
}

impl Request {
    /// One line for people: `POST town/bank/charge`.
    #[must_use]
    pub fn line(&self) -> String {
        let url = self.url.split_once("://").map_or(self.url.as_str(), |u| u.1);
        let url = url.split(['?', '#']).next().unwrap_or_default();
        // Some services want their secret in the address.
        format!("{} {}", self.method, url.trim_end_matches('/'))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Phone,
    Mail,
    Slack,
    Telegram,
    Whatsapp,
    Resend,
}

pub const WAYS: [(&str, By); 6] = [
    ("phone", By::Phone),
    ("mail", By::Mail),
    ("slack", By::Slack),
    ("telegram", By::Telegram),
    ("whatsapp", By::Whatsapp),
    ("resend", By::Resend),
];

impl By {
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        WAYS.iter().find(|w| w.0 == name).map(|w| w.1)
    }

    /// What has to be filled in: a secret, a sender, a subject.
    #[must_use]
    pub const fn needs(self) -> (bool, bool, bool) {
        match self {
            Self::Phone => (false, false, false),
            Self::Mail => (false, false, true),
            Self::Slack | Self::Telegram => (true, false, false),
            Self::Whatsapp => (true, true, false),
            Self::Resend => (true, true, true),
        }
    }
}

pub struct Message<'a> {
    pub to: &'a str,
    pub from: &'a str,
    pub subject: &'a str,
    pub text: &'a str,
    /// The name of the secret, not the secret.
    pub secret: &'a str,
}

#[must_use]
pub fn request(by: By, m: &Message) -> Request {
    let secret = format!("{}{}{}", SECRET.0, m.secret, SECRET.1);
    let bearer = vec![("authorization".to_owned(), format!("Bearer {secret}"))];
    let (url, headers, body) = match by {
        By::Phone => ("http://town/phone".into(), vec![], json!({ "to": m.to, "text": m.text })),
        By::Mail => ("http://town/mail".into(), vec![], json!({ "to": m.to, "subject": m.subject, "text": m.text })),
        By::Slack => (secret, vec![], json!({ "text": m.text })),
        By::Telegram => (
            format!("https://api.telegram.org/bot{secret}/sendMessage"),
            vec![],
            json!({ "chat_id": m.to, "text": m.text }),
        ),
        By::Whatsapp => (
            format!("https://graph.facebook.com/v23.0/{}/messages", m.from),
            bearer,
            json!({ "messaging_product": "whatsapp", "to": m.to, "type": "text", "text": { "body": m.text } }),
        ),
        By::Resend => (
            "https://api.resend.com/emails".into(),
            bearer,
            json!({ "from": m.from, "to": [m.to], "subject": m.subject, "text": m.text }),
        ),
    };
    Request { method: "POST".into(), url, headers, body }
}
