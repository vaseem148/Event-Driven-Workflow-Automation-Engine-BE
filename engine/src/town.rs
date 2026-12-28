//! The practice town: a bank, a courier, a stock room and phones that ring, all made up. Workflows can be tried on it, and
//! somebody can switch the bank off to see what happens then.
//!
//! What it answers depends only on what it is asked, by whom, and how often.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    dice::Dice,
    time::{self, HOUR, MINUTE, Wall},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    #[default]
    Fine,
    Slow,
    Down,
}

pub const SERVICES: [(&str, &str); 6] = [
    ("bank", "The bank"),
    ("stock", "The stock room"),
    ("courier", "The courier"),
    ("phone", "The phone company"),
    ("bills", "The bookkeeper"),
    ("supplier", "The supplier"),
];

pub struct Asked<'a> {
    pub method: &'a str,
    /// Without the slash in front: `bank/charge`.
    pub path: &'a str,
    pub body: &'a Value,
    /// The same key is the same request, sent again.
    pub key: &'a str,
    pub times: u32,
    pub now: i64,
    pub east: i32,
}

#[derive(Debug, Default)]
pub struct Said {
    pub status: u16,
    pub body: Value,
    /// Milliseconds until the answer comes.
    pub took: i64,
    /// What happens because of it, some time later.
    pub later: Vec<Later>,
    pub letter: Option<Letter>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Later {
    pub after: i64,
    pub event: &'static str,
    pub about: String,
    pub data: Value,
}

/// Something that arrives on a phone or in a mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    pub by: &'static str,
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// Which of them has to answer this.
#[must_use]
pub fn service(path: &str) -> &'static str {
    match path.split('/').next().unwrap_or_default() {
        "bank" => "bank",
        "stock" | "shelf" => "stock",
        "courier" => "courier",
        "phone" | "mail" => "phone",
        "bills" => "bills",
        "supplier" => "supplier",
        _ => "",
    }
}

struct Thing(&'static str, &'static str, i64);

const THINGS: [Thing; 8] = [
    Thing("KET-01", "Copper kettle", 240),
    Thing("PAN-28", "Frying pan", 165),
    Thing("CUP-06", "Six tea cups", 95),
    Thing("KNF-03", "Three knives", 210),
    Thing("TOW-04", "Four tea towels", 48),
    Thing("JUG-15", "Water jug", 72),
    Thing("BRD-02", "Bread board", 85),
    Thing("POT-05", "Soup pot", 320),
];

const PEOPLE: [&str; 24] = [
    "Noor Rahman",
    "Arjun Menon",
    "Maricel Santos",
    "Youssef Haddad",
    "Emma Clarke",
    "Fatima Al Suwaidi",
    "Karthik Iyer",
    "Rania Mansour",
    "Paolo Reyes",
    "Ingrid Weber",
    "Bilal Qureshi",
    "Priya Nair",
    "Omar Farouk",
    "Grace Navarro",
    "Daniel Okafor",
    "Mariam Al Falasi",
    "Imran Siddiqui",
    "Sophie Moreau",
    "Divya Pillai",
    "Tarek Khoury",
    "Angela Mendoza",
    "Luca Rossi",
    "Zainab Khan",
    "Rohan Shah",
];

const AREAS: [&str; 10] =
    ["Al Quoz", "Deira", "Jumeirah", "Marina", "Karama", "Al Barsha", "Mirdif", "Business Bay", "Satwa", "Al Nahda"];

fn phone(dice: &mut Dice) -> String {
    // 050 000 is not given to anybody.
    format!("+97150000{:04}", dice.within(0, 9999))
}

/// Somebody buys something in the shop.
#[must_use]
pub fn order(dice: &mut Dice, number: i64) -> Value {
    let mut items: Vec<Value> = vec![];
    let mut total = 0;
    for _ in 0..1 + dice.within(0, 1) + dice.within(0, 2) {
        let t = dice.one(&THINGS);
        if items.iter().any(|i| i["sku"] == t.0) {
            continue;
        }
        let many = if dice.chance(0.8) { 1 } else { 2 };
        total += t.2 * many;
        items.push(json!({ "sku": t.0, "name": t.1, "many": many, "price": t.2 }));
    }
    json!({
        "number": format!("N{number}"),
        "name": dice.one(&PEOPLE),
        "phone": phone(dice),
        "area": dice.one(&AREAS),
        "card": format!("**** {:04}", dice.within(0, 9999)),
        "items": items,
        "total": total,
    })
}

/// Somebody has written into the form of the web page.
#[must_use]
pub fn lead(dice: &mut Dice) -> Value {
    let wishes = [
        "Forty cups for our new office kitchen, please.",
        "Do you deliver to Sharjah?",
        "We open a cafe in March and need pots, pans and knives for eight cooks.",
        "Is the copper kettle fine for induction?",
        "Can I order the bread board with a name on it?",
    ];
    let pieces = *dice.one(&[1, 2, 6, 24, 40, 120]);
    json!({ "name": dice.one(&PEOPLE), "phone": phone(dice), "pieces": pieces, "text": dice.one(&wishes) })
}

#[must_use]
pub fn answer(a: &Asked, mood: Mood) -> Said {
    // The luck of the request, and the luck of this one attempt.
    let mut dice = Dice::of(a.key);
    let mut now = Dice::of(&format!("{} {}", a.key, a.times));
    let took = if mood == Mood::Slow { now.within(4_000, 9_000) } else { now.within(260, 900) };
    let say = |status, body| Said { status, body, took, ..Said::default() };
    if mood == Mood::Down {
        return Said { took: now.within(150, 400), ..say(503, json!({ "error": "closed at the moment" })) };
    }
    let text = |name: &str| match &a.body[name] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    // Even a good bank has a bad moment.
    if service(a.path) == "bank" && now.chance(0.07) {
        return say(502, json!({ "error": "the line broke" }));
    }
    match (a.method, a.path) {
        ("POST", "stock/check") => {
            let missing: Vec<&Value> = a.body["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|_| dice.chance(0.045))
                .map(|i| if i["name"].is_null() { i } else { &i["name"] })
                .collect();
            say(200, json!({ "available": missing.is_empty(), "missing": missing }))
        }
        ("GET", "shelf") => {
            let all: Vec<Value> = THINGS
                .iter()
                .map(|t| {
                    let least = dice.within(4, 9) * 2;
                    let left =
                        if dice.chance(0.45) { dice.within(0, least - 1) } else { dice.within(least, least * 4) };
                    json!({ "sku": t.0, "name": t.1, "left": left, "least": least })
                })
                .collect();
            say(200, all.into())
        }
        ("POST", "bank/charge") => {
            let Some(amount) = a.body["amount"].as_f64().filter(|x| *x > 0.0) else {
                return say(422, json!({ "error": "an amount is needed" }));
            };
            if dice.chance(0.06) {
                return say(402, json!({ "error": "the card was declined" }));
            }
            let receipt = format!("R-{}", dice.within(100_000, 999_999));
            say(200, json!({ "receipt": receipt, "paid": a.body["amount"], "fee": (amount * 1.9).round() / 100.0 }))
        }
        ("POST", "bank/refund") => say(200, json!({ "receipt": text("receipt"), "refunded": true })),
        ("POST", "courier/parcels") => {
            let parcel = format!("P-{}", dice.within(10_000, 99_999));
            let mut after = dice.within(3 * HOUR, 26 * HOUR);
            // Nobody rings at a door between nine in the evening and eight in the morning.
            if !(8..21).contains(&Wall::at(a.now + after, a.east).hour) {
                after += 11 * HOUR;
            }
            let arrives = time::iso(a.now + after.max(24 * HOUR), a.east);
            // One in twenty gets lost, so that somebody has to say sorry.
            let later = (!dice.chance(0.05)).then(|| Later {
                after,
                event: "parcel.delivered",
                about: parcel.clone(),
                data: json!({ "parcel": parcel, "order": text("order"), "at": time::iso(a.now + after, a.east) }),
            });
            Said { later: later.into_iter().collect(), ..say(201, json!({ "parcel": parcel, "arrives": arrives })) }
        }
        ("GET", "bills/unpaid") => {
            let mut all = vec![];
            let mut later = vec![];
            for _ in 0..dice.within(3, 6) {
                let number = format!("B-{}", dice.within(1000, 9999));
                let (name, amount) = (*dice.one(&PEOPLE), dice.within(4, 60) * 25);
                all.push(json!({
                    "number": number, "name": name, "phone": phone(&mut dice), "amount": amount, "days": dice.within(3, 40),
                }));
                if dice.chance(0.65) {
                    let data = json!({ "bill": number, "amount": amount });
                    let after = dice.within(2 * HOUR, 40 * HOUR);
                    later.push(Later { after, event: "bill.paid", about: number, data });
                }
            }
            Said { later, ..say(200, all.into()) }
        }
        ("POST", "supplier/orders") => {
            let days = dice.within(1, 4);
            say(201, json!({ "order": format!("S-{}", dice.within(1000, 9999)), "sku": text("sku"), "days": days }))
        }
        ("POST", "phone" | "mail") => {
            let (by, to) = (if a.path == "phone" { "phone" } else { "mail" }, text("to"));
            if to.trim().is_empty() || text("text").trim().is_empty() {
                return say(422, json!({ "error": "a message needs somebody to go to, and a text" }));
            }
            let letter = Letter { by, to, subject: text("subject"), text: text("text") };
            Said {
                letter: Some(letter),
                ..say(200, json!({ "message": format!("M-{}", dice.within(10_000, 99_999)) }))
            }
        }
        _ => {
            let known = "stock/check, shelf, bank/charge, bank/refund, courier/parcels, bills/unpaid, supplier/orders, phone, mail";
            say(
                404,
                json!({ "error": format!("nobody in town answers to {} {}. There is: {known}", a.method, a.path) }),
            )
        }
    }
}

/// How long the manager thinks about a question before somebody else answers it, and what the answer is.
#[must_use]
pub fn manager(code: &str) -> (i64, bool) {
    let mut dice = Dice::of(code);
    (dice.within(70 * MINUTE, 5 * HOUR), dice.chance(0.86))
}
