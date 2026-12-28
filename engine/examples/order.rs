//! One order, from the shop to the door, in a house that exists only in memory. The bank is closed when it comes in, and
//! after every single step the lights go out: all that is left is the list of what has happened.
//!
//!     cargo run --example order [plan.json]

use std::{env, error::Error, fs};

use barid_engine::{
    SAMPLES,
    plan::Plan,
    run::{Fact, Status},
    sim::Sim,
    time::{DAY, HOUR, MINUTE, say, write},
    town::Mood,
};
use serde_json::Value;

const DUBAI: i32 = 240;
/// Monday, 28 December 2026, ten o'clock in the morning.
const MONDAY: i64 = 1_798_437_600_000;

fn main() -> Result<(), Box<dyn Error>> {
    let text = env::args().nth(1).map_or_else(|| Ok(SAMPLES[0].3.to_owned()), fs::read_to_string)?;
    let plan: Plan = serde_json::from_str(&text)?;
    let start = plan.stations.iter().find(|s| s.kind == "hook").ok_or("Nothing can come in here.")?;
    let name = |id: &str| plan.stations.iter().find(|s| s.id == id).map_or("", |s| s.name.as_str());

    let mut house = Sim::new(&plan, MONDAY, DUBAI);
    house.manager = true;
    house.moods.insert("bank".into(), Mood::Down);
    let run = house.begin(&start.id, start.with.get("sample").cloned().unwrap_or_default(), "example-");
    let (mut told, mut outages) = (0, 0);
    loop {
        for (at, fact) in &house.flights[run].facts[told..] {
            if let Some((station, words)) = line(fact, *at) {
                println!("{}  {:<27}{words}", write(*at, DUBAI, "ddd HH:mm:ss"), name(station));
            }
        }
        told = house.flights[run].facts.len();
        let Some(next) = house.next().filter(|at| *at < MONDAY + 30 * DAY) else { break };
        if next > MONDAY + 2 * MINUTE {
            house.moods.insert("bank".into(), Mood::Fine);
        }
        house.until(next);
        house.restart(run);
        outages += 1;
    }

    println!("\nWhat people have heard of it:");
    for (at, _, letter) in &house.letters {
        println!("{}  {}", write(*at, DUBAI, "ddd HH:mm"), letter.text);
    }
    let facts = &house.flights[run].facts;
    let paid = facts.iter().filter(|(_, f)| matches!(f, Fact::Passed { at, out, .. } if at == "bank" && out == "out"));
    let times = match paid.count() {
        0 => "never".to_owned(),
        1 => "once".to_owned(),
        n => format!("{n} times"),
    };
    let end = if house.flights[run].run.status() == Status::Done { "is done" } else { "is not done" };
    println!("\nThe lights went out {outages} times. The card was charged {times}, and the order {end}.");
    Ok(())
}

/// One fact in a few words, if it is worth a line.
fn line(fact: &Fact, now: i64) -> Option<(&str, String)> {
    let short = |v: &Value| {
        let text = v.to_string();
        if text.chars().count() > 52 { text.chars().take(51).chain(['…']).collect() } else { text }
    };
    Some(match fact {
        Fact::Began { at, data, .. } => (at, short(data)),
        Fact::Passed { at, value: Some(v), .. } => (at, short(v)),
        Fact::Failed { at, why, again, .. } => (at, format!("{why}. Again in {}", say(again - now))),
        Fact::Slept { at, until, .. } => {
            let left = until - now;
            (at, format!("waits, {} at most", if left > HOUR { say(left) } else { format!("{} min", left / MINUTE) }))
        }
        Fact::Died { at, why, .. } => (at, format!("dead letter: {why}")),
        _ => return None,
    })
}
