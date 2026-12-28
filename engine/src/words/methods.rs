use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use serde_json::Value;

use super::{
    Oops,
    eval::{Scope, big, decimal, eval, fields, kind, near, number, order, same, show, truth, value},
    parse::{Node, What},
};
use crate::time;

/// Everything that can be asked, for the list that opens while somebody types: of what, name, how it is used, what it does.
pub const METHODS: &[(&str, &str, &str, &str)] = &[
    ("", "now", "now()", "The time at this moment"),
    ("", "min", "min(a, b)", "The smallest of them"),
    ("", "max", "max(a, b)", "The biggest of them"),
    ("text", "upper", "upper()", "In capital letters"),
    ("text", "lower", "lower()", "In small letters"),
    ("text", "capital", "capital()", "With a capital at the beginning"),
    ("text", "trim", "trim()", "Without spaces at both ends"),
    ("text", "contains", "contains(\"…\")", "Is this in it?"),
    ("text", "starts", "starts(\"…\")", "Does it begin like this?"),
    ("text", "ends", "ends(\"…\")", "Does it end like this?"),
    ("text", "replace", "replace(\"a\", \"b\")", "Every a becomes b"),
    ("text", "split", "split(\",\")", "Cuts it into a list"),
    ("text", "digits", "digits()", "Only the digits, for phone numbers"),
    ("text", "number", "number()", "Reads it as a number"),
    ("text", "slice", "slice(0, 10)", "A part of it"),
    ("time", "plus", "plus(\"2 days\")", "Later by this much"),
    ("time", "minus", "minus(\"1 hour\")", "Earlier by this much"),
    ("time", "format", "format(\"ddd D MMM, HH:mm\")", "Writes it for people"),
    ("time", "weekday", "weekday()", "Monday, Tuesday, …"),
    ("time", "hour", "hour()", "0 to 23"),
    ("list", "map", "map(i => i.price)", "Something of every entry"),
    ("list", "filter", "filter(i => i.price > 10)", "Only the entries for which this is true"),
    ("list", "find", "find(i => i.id == 7)", "The first entry for which this is true"),
    ("list", "any", "any(i => i.late)", "Is it true for one of them?"),
    ("list", "all", "all(i => i.paid)", "Is it true for all of them?"),
    ("list", "sum", "sum(i => i.price)", "Everything together"),
    ("list", "min", "min()", "The smallest"),
    ("list", "max", "max()", "The biggest"),
    ("list", "count", "count(i => i.late)", "For how many is it true?"),
    ("list", "first", "first()", "The first entry"),
    ("list", "last", "last()", "The last entry"),
    ("list", "sort", "sort(i => i.price)", "In order, the smallest first"),
    ("list", "reverse", "reverse()", "The other way round"),
    ("list", "unique", "unique()", "Every entry only once"),
    ("list", "join", "join(\", \")", "One text out of all of them"),
    ("list", "contains", "contains(7)", "Is this in it?"),
    ("list", "slice", "slice(0, 10)", "A part of it"),
    ("number", "round", "round(2)", "With this many decimals"),
    ("number", "floor", "floor()", "Rounded down"),
    ("number", "ceil", "ceil()", "Rounded up"),
    ("number", "abs", "abs()", "Without the minus"),
    ("number", "money", "money(\"AED\")", "AED 1,234.50"),
    ("object", "keys", "keys()", "The names of its fields"),
    ("object", "values", "values()", "What is in its fields"),
    ("object", "with", "with({ a: 1 })", "The same with other fields on top"),
];

struct Here<'a, 'b> {
    name: &'a str,
    all: &'a [Node],
    n: &'a Node,
    s: &'a Scope<'b>,
}

impl Here<'_, '_> {
    fn oops<T>(&self, text: String) -> Result<T, Oops> {
        Err(Oops::new(text, self.n.from, self.n.to))
    }

    fn arg(&self, i: usize) -> Result<Value, Oops> {
        let Some(x) = self.all.get(i) else {
            return self.oops(format!("{}() needs something in its brackets.", self.name));
        };
        eval(x, self.s)
    }

    fn text(&self, i: usize) -> Result<String, Oops> {
        match self.arg(i)? {
            Value::String(t) => Ok(t),
            v @ (Value::Number(_) | Value::Bool(_)) => Ok(show(&v)),
            v => self.oops(format!("{}() needs a text, and this is {}.", self.name, kind(&v))),
        }
    }

    fn whole(&self, i: usize, none: i64) -> Result<i64, Oops> {
        if i >= self.all.len() {
            return Ok(none);
        }
        match self.arg(i)? {
            Value::Number(x) => Ok(decimal(&x).and_then(|d| d.trunc().to_i64()).unwrap_or(none)),
            v => self.oops(format!("{}() needs a number, and this is {}.", self.name, kind(&v))),
        }
    }

    /// Asks the function in the brackets about one entry. Without a function it is the entry itself.
    fn of(&self, entry: &Value) -> Result<Value, Oops> {
        match self.all.first() {
            None => Ok(entry.clone()),
            Some(Node { what: What::Each(name, inside), .. }) => eval(inside, &self.s.with(name, entry)),
            Some(_) => self.oops(format!("{}() needs a function, for example {}(i => i.price).", self.name, self.name)),
        }
    }
}

pub fn call(name: &str, all: &[Node], n: &Node, s: &Scope) -> Result<Value, Oops> {
    let here = Here { name, all, n, s };
    match name {
        "now" => Ok(Value::String(time::iso(s.now, s.east))),
        "min" | "max" => best(&here, all.iter().map(|x| eval(x, s)).collect::<Result<_, _>>()?),
        _ => {
            let known =
                near(name, METHODS.iter().map(|m| m.1)).map_or(String::new(), |w| format!(" Did you mean {w}()?"));
            here.oops(format!("There is no {name}() to call.{known}"))
        }
    }
}

fn best(h: &Here, all: Vec<Value>) -> Result<Value, Oops> {
    let mut out: Option<Value> = None;
    for v in all.into_iter().filter(|v| !v.is_null()) {
        let Some(o) = &out else {
            out = Some(v);
            continue;
        };
        let Some(c) = order(&v, o) else {
            return h.oops(format!("{} and {} cannot be compared.", big(kind(&v)), kind(o)));
        };
        if (h.name == "min" && c.is_lt()) || (h.name == "max" && c.is_gt()) {
            out = Some(v);
        }
    }
    Ok(out.unwrap_or(Value::Null))
}

pub fn ask(of: &Value, name: &str, all: &[Node], n: &Node, s: &Scope) -> Result<Value, Oops> {
    let h = Here { name, all, n, s };
    match (of, name) {
        // What is not there stays nothing, whatever is asked of it.
        (Value::Null, _) => Ok(match name {
            "length" | "count" | "sum" => 0.into(),
            "any" | "contains" | "starts" | "ends" => false.into(),
            "all" => true.into(),
            _ => Value::Null,
        }),
        (_, "text") => Ok(Value::String(show(of))),
        (Value::String(t), _) => text(&h, t),
        (Value::Array(a), _) => list(&h, a),
        (Value::Number(x), _) => match decimal(x) {
            Some(d) => math(&h, d),
            None => h.oops("This number is too big.".into()),
        },
        (Value::Object(o), "keys") => Ok(o.keys().cloned().collect::<Vec<_>>().into()),
        (Value::Object(o), "values") => Ok(Value::Array(o.values().cloned().collect())),
        (Value::Object(o), "with") => match h.arg(0)? {
            Value::Object(more) => Ok(fields(o.clone().into_iter().chain(more).collect())),
            v => h.oops(format!("with() needs an object, and this is {}.", kind(&v))),
        },
        _ => unknown(&h, of),
    }
}

fn unknown(h: &Here, of: &Value) -> Result<Value, Oops> {
    let kinds: &[&str] = match of {
        Value::String(_) => &["text", "time"],
        Value::Array(_) => &["list"],
        Value::Number(_) => &["number"],
        _ => &["object"],
    };
    let mine = METHODS.iter().filter(|m| kinds.contains(&m.0)).map(|m| m.1);
    let hint = near(h.name, mine).map_or(String::new(), |w| format!(" Did you mean {w}()?"));
    h.oops(format!("{} has no {}().{hint}", big(kind(of)), h.name))
}

fn cut(h: &Here, long: usize) -> Result<(usize, usize), Oops> {
    let long = long as i64;
    let fit = |i: i64| (if i < 0 { long + i } else { i }).clamp(0, long);
    let (a, b) = (fit(h.whole(0, 0)?), fit(h.whole(1, long)?));
    Ok((a as usize, b.max(a) as usize))
}

fn text(h: &Here, t: &str) -> Result<Value, Oops> {
    h.s.burn(h.n, t.len() / 64)?;
    let when = || time::read(t, h.s.east);
    Ok(match h.name {
        "length" => t.chars().count().into(),
        "upper" => t.to_uppercase().into(),
        "lower" => t.to_lowercase().into(),
        "capital" => big(t).into(),
        "trim" => t.trim().into(),
        "digits" => t.chars().filter(char::is_ascii_digit).collect::<String>().into(),
        "contains" => t.to_lowercase().contains(&h.text(0)?.to_lowercase()).into(),
        "starts" => t.starts_with(&h.text(0)?).into(),
        "ends" => t.ends_with(&h.text(0)?).into(),
        "replace" => {
            let (a, b) = (h.text(0)?, h.text(1)?);
            if a.is_empty() || t.matches(&a).count() * b.len() > 200_000 {
                return h.oops("This cannot be replaced.".into());
            }
            t.replace(&a, &b).into()
        }
        "split" => {
            let by = h.text(0)?;
            let parts: Vec<&str> = if by.is_empty() { vec![t] } else { t.split(&by).map(str::trim).collect() };
            h.s.burn(h.n, parts.len())?;
            parts.into()
        }
        "slice" => {
            let (a, b) = cut(h, t.chars().count())?;
            t.chars().skip(a).take(b - a).collect::<String>().into()
        }
        "number" => {
            let plain: String = t.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-')).collect();
            number(&plain).map_or(Value::Null, value)
        }
        "plus" | "minus" | "format" | "weekday" | "hour" => {
            let Some(ms) = when() else { return h.oops(format!("“{}” is no time.", short(t))) };
            match h.name {
                "format" => time::write(ms, h.s.east, &h.text(0)?).into(),
                "weekday" => time::WEEKDAYS[time::Wall::at(ms, h.s.east).weekday() as usize].into(),
                "hour" => time::Wall::at(ms, h.s.east).hour.into(),
                _ => {
                    let by = h.text(0)?;
                    let Some(span) = time::span(&by) else {
                        return h.oops(format!("“{}” is no length of time. Try “2 days”.", short(&by)));
                    };
                    time::iso(if h.name == "plus" { ms + span } else { ms - span }, h.s.east).into()
                }
            }
        }
        _ => return unknown(h, &Value::String(String::new())),
    })
}

fn short(t: &str) -> String {
    if t.chars().count() > 40 { t.chars().take(38).collect::<String>() + "…" } else { t.to_owned() }
}

fn math(h: &Here, d: Decimal) -> Result<Value, Oops> {
    let half = RoundingStrategy::MidpointAwayFromZero;
    Ok(match h.name {
        "round" => value(d.round_dp_with_strategy(h.whole(0, 0)?.clamp(0, 20) as u32, half)),
        "floor" => value(d.floor()),
        "ceil" => value(d.ceil()),
        "abs" => value(d.abs()),
        "money" => {
            let text = format!("{:.2}", d.abs().round_dp_with_strategy(2, half));
            let (whole, rest) = text.split_once('.').unwrap_or((&text, "00"));
            let mut out = String::new();
            for (i, c) in whole.chars().enumerate() {
                if i > 0 && (whole.len() - i) % 3 == 0 {
                    out.push(',');
                }
                out.push(c);
            }
            let sign = if d.is_sign_negative() && !d.is_zero() { "-" } else { "" };
            let coin = if h.all.is_empty() { String::new() } else { h.text(0)? + " " };
            format!("{coin}{sign}{out}.{rest}").into()
        }
        _ => return unknown(h, &0.into()),
    })
}

fn list(h: &Here, a: &[Value]) -> Result<Value, Oops> {
    h.s.burn(h.n, a.len())?;
    let asked = || a.iter().map(|x| h.of(x)).collect::<Result<Vec<_>, _>>();
    let good = || a.iter().map(|x| Ok(truth(&h.of(x)?))).collect::<Result<Vec<bool>, Oops>>();
    Ok(match h.name {
        "length" => a.len().into(),
        "map" => asked()?.into(),
        "filter" => a.iter().zip(good()?).filter(|x| x.1).map(|x| x.0.clone()).collect::<Vec<_>>().into(),
        "find" => a.iter().zip(good()?).find(|x| x.1).map_or(Value::Null, |x| x.0.clone()),
        "any" => good()?.contains(&true).into(),
        "all" => (!good()?.contains(&false)).into(),
        "count" => good()?.iter().filter(|g| **g).count().into(),
        "sum" => {
            let mut total = Decimal::ZERO;
            for v in asked()? {
                let x = match &v {
                    Value::Null => continue,
                    Value::Number(x) => decimal(x),
                    v => return h.oops(format!("sum() adds numbers, and one of these is {}.", kind(v))),
                };
                let Some(t) = x.and_then(|x| total.checked_add(x)) else {
                    return h.oops("This number is too big.".into());
                };
                total = t;
            }
            value(total)
        }
        "min" | "max" => best(h, asked()?)?,
        "first" => a.first().cloned().unwrap_or(Value::Null),
        "last" => a.last().cloned().unwrap_or(Value::Null),
        "reverse" => a.iter().rev().cloned().collect::<Vec<_>>().into(),
        "unique" => {
            h.s.burn(h.n, a.len() * a.len() / 16)?;
            let mut out: Vec<Value> = vec![];
            for x in a {
                if !out.iter().any(|o| same(o, x)) {
                    out.push(x.clone());
                }
            }
            out.into()
        }
        "sort" => {
            let mut all: Vec<(Value, &Value)> = asked()?.into_iter().zip(a).collect();
            let mut odd = None;
            all.sort_by(|x, y| {
                order(&x.0, &y.0).unwrap_or_else(|| {
                    odd = Some((kind(&x.0), kind(&y.0)));
                    std::cmp::Ordering::Equal
                })
            });
            if let Some((x, y)) = odd {
                return h.oops(format!("{} and {y} have no order.", big(x)));
            }
            all.into_iter().map(|x| x.1.clone()).collect::<Vec<_>>().into()
        }
        "join" => {
            let by = if h.all.is_empty() { ", ".to_owned() } else { h.text(0)? };
            a.iter().map(show).collect::<Vec<_>>().join(&by).into()
        }
        "contains" => {
            let what = h.arg(0)?;
            a.iter().any(|x| same(x, &what)).into()
        }
        "slice" => {
            let (from, to) = cut(h, a.len())?;
            a[from..to].to_vec().into()
        }
        _ => return unknown(h, &Value::Array(vec![])),
    })
}
