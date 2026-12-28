use std::{cell::Cell, collections::BTreeMap, sync::Arc};

use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde_json::{Map, Number, Value};

use super::{
    Oops, methods,
    parse::{Node, Op, Part, Text, What, object},
};

pub type Values = BTreeMap<String, Arc<Value>>;

/// What an expression can see.
pub struct Scope<'a> {
    pub values: &'a Values,
    /// The time, and minutes east of Greenwich.
    pub now: i64,
    pub east: i32,
    /// The one name that a function has given to an entry of a list, and the scope around it.
    own: Option<(&'a str, &'a Value, &'a Scope<'a>)>,
    /// How much work is left before it is too much.
    fuel: &'a Cell<u32>,
}

impl<'a> Scope<'a> {
    #[must_use]
    pub const fn new(values: &'a Values, now: i64, east: i32, fuel: &'a Cell<u32>) -> Self {
        Self { values, now, east, own: None, fuel }
    }

    /// Steps that one expression may take.
    pub const FUEL: u32 = 200_000;

    pub(super) const fn with<'b>(&'b self, name: &'b str, value: &'b Value) -> Scope<'b>
    where
        'a: 'b,
    {
        Scope { values: self.values, now: self.now, east: self.east, own: Some((name, value, self)), fuel: self.fuel }
    }

    fn find(&self, name: &str) -> Option<&Value> {
        let mut here = self;
        while let Some((own, value, around)) = here.own {
            if own == name {
                return Some(value);
            }
            here = around;
        }
        self.values.get(name).map(|v| &**v)
    }

    pub(super) fn burn(&self, n: &Node, steps: usize) -> Result<(), Oops> {
        let left = self.fuel.get().checked_sub(steps as u32 + 1);
        let Some(left) = left else {
            return Err(Oops::new("This takes too long to work out.", n.from, n.to));
        };
        self.fuel.set(left);
        Ok(())
    }
}

/// A place in a value where a secret belongs. The secret itself is put in at the last moment, and never written down.
pub const SECRET: (char, char) = ('\u{27e6}', '\u{27e7}');

/// Puts the secrets in.
pub fn unseal(text: &str, find: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find(SECRET.0) {
        let after = &rest[open + SECRET.0.len_utf8()..];
        let Some(end) = after.find(SECRET.1) else { break };
        let name = &after[..end];
        out += &rest[..open];
        out += &find(name).ok_or_else(|| format!("There is no secret called “{name}”."))?;
        rest = &after[end + SECRET.1.len_utf8()..];
    }
    out += rest;
    Ok(out)
}

pub fn number(text: &str) -> Option<Decimal> {
    text.parse().ok().or_else(|| Decimal::from_scientific(text).ok())
}

pub fn decimal(n: &Number) -> Option<Decimal> {
    if let Some(i) = n.as_i64() {
        return Some(i.into());
    }
    number(&n.to_string())
}

pub fn value(d: Decimal) -> Value {
    let d = d.normalize();
    if d.scale() == 0
        && let Some(i) = d.to_i64()
    {
        return i.into();
    }
    d.to_string().parse::<f64>().ok().and_then(Number::from_f64).map_or(Value::Null, Value::Number)
}

/// How a value reads in the middle of a sentence.
#[must_use]
pub fn show(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(all) if all.iter().all(|x| !x.is_object() && !x.is_array()) => {
            all.iter().map(show).collect::<Vec<_>>().join(", ")
        }
        other => other.to_string(),
    }
}

/// Nothing, no, zero and what is empty are not true.
#[must_use]
pub fn truth(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

pub(super) fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "nothing",
        Value::Bool(_) => "a yes or no",
        Value::Number(_) => "a number",
        Value::String(_) => "a text",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

pub(super) fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => decimal(x) == decimal(y),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

pub(super) fn order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => Some(decimal(x)?.cmp(&decimal(y)?)),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

/// The nearest of these words, if it is near enough to be a slip of the finger.
pub fn near<'a>(word: &str, all: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let far = |a: &str, b: &str| {
        let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for i in 1..=a.len() {
            let mut before = row[0];
            row[0] = i;
            for j in 1..=b.len() {
                let up = row[j];
                row[j] = (before + usize::from(a[i - 1] != b[j - 1])).min(up + 1).min(row[j - 1] + 1);
                before = up;
            }
        }
        row[b.len()]
    };
    let best = all.into_iter().map(|w| (far(word, w), w)).min_by_key(|x| x.0)?;
    (best.0 <= 1 + word.chars().count() / 4).then_some(best.1)
}

/// A field of something. What is not there is nothing, so that a missing address does not stop an order.
fn field(v: &Value, name: &str) -> Value {
    match v {
        Value::Object(o) => o.get(name).cloned().unwrap_or(Value::Null),
        Value::Array(a) if name == "length" => a.len().into(),
        Value::Array(a) => name.parse::<usize>().ok().and_then(|i| a.get(i)).cloned().unwrap_or(Value::Null),
        Value::String(s) if name == "length" => s.chars().count().into(),
        _ => Value::Null,
    }
}

pub fn eval(n: &Node, s: &Scope) -> Result<Value, Oops> {
    s.burn(n, 0)?;
    let oops = |text: String| Err(Oops::new(text, n.from, n.to));
    Ok(match &n.what {
        What::Fixed(v) => v.clone(),
        What::Name(name) => match s.find(name) {
            Some(v) => {
                s.burn(n, weight(v) / 64)?;
                v.clone()
            }
            None if name == "secret" => return oops("A secret needs its name: secret.BANK_KEY".into()),
            None => {
                let near = near(name, s.values.keys().map(String::as_str));
                let hint = near.map_or(String::new(), |w| format!(" Did you mean “{w}”?"));
                return oops(format!("There is no “{name}” here.{hint}"));
            }
        },
        What::Get(of, name) => {
            // Whole objects are only copied when somebody wants a whole object.
            if let Some(v) = path(n, s) {
                s.burn(n, weight(v) / 64)?;
                return Ok(v.clone());
            }
            if matches!(&of.what, What::Name(root) if root == "secret") && s.find("secret").is_none() {
                return Ok(Value::String(format!("{}{name}{}", SECRET.0, SECRET.1)));
            }
            field(&eval(of, s)?, name)
        }
        What::At(of, inside) => {
            let (of, inside) = (eval(of, s)?, eval(inside, s)?);
            match (&of, &inside) {
                (Value::Array(a), Value::Number(i)) => {
                    let i = i.as_i64().unwrap_or(i64::MAX);
                    let i = if i < 0 { a.len() as i64 + i } else { i };
                    usize::try_from(i).ok().and_then(|i| a.get(i)).cloned().unwrap_or(Value::Null)
                }
                (_, Value::String(name)) => field(&of, name),
                (Value::Null, _) => Value::Null,
                _ => return oops(format!("{} has no entry number {}.", big(kind(&of)), show(&inside))),
            }
        }
        What::List(all) => Value::Array(all.iter().map(|x| eval(x, s)).collect::<Result<_, _>>()?),
        What::Map(all) => {
            let mut out = Map::new();
            for (k, x) in all {
                out.insert(k.clone(), eval(x, s)?);
            }
            Value::Object(out)
        }
        What::Not(of) => Value::Bool(!truth(&eval(of, s)?)),
        What::Minus(of) => match eval(of, s)? {
            Value::Number(x) => value(-decimal(&x).unwrap_or_default()),
            other => return oops(format!("{} has no minus.", big(kind(&other)))),
        },
        What::If(test, yes, no) => {
            if truth(&eval(test, s)?) {
                eval(yes, s)?
            } else {
                eval(no, s)?
            }
        }
        What::Two(op, a, b) => two(*op, a, b, n, s)?,
        What::Call(name, all) => methods::call(name, all, n, s)?,
        What::Ask(of, name, all) => methods::ask(&eval(of, s)?, name, all, n, s)?,
        What::Each(..) => return oops("This belongs into a function like .map(i => i.price).".into()),
    })
}

/// `order.customer.name` without copying the order.
fn path<'v>(n: &Node, s: &'v Scope) -> Option<&'v Value> {
    match &n.what {
        What::Name(name) => s.find(name),
        What::Get(of, name) => path(of, s)?.as_object()?.get(name),
        _ => None,
    }
}

fn weight(v: &Value) -> usize {
    match v {
        Value::Array(a) => 1 + a.iter().map(weight).sum::<usize>(),
        Value::Object(o) => 1 + o.values().map(weight).sum::<usize>(),
        Value::String(s) => 1 + s.len() / 64,
        _ => 1,
    }
}

pub(super) fn big(text: &str) -> String {
    let mut c = text.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

/// Texts that grow with every step would fill the memory.
const LONG: usize = 256 * 1024;

fn two(op: Op, a: &Node, b: &Node, n: &Node, s: &Scope) -> Result<Value, Oops> {
    let oops = |text: String| Err(Oops::new(text, n.from, n.to));
    let left = eval(a, s)?;
    match op {
        Op::And => return Ok(Value::Bool(truth(&left) && truth(&eval(b, s)?))),
        Op::Or => return Ok(Value::Bool(truth(&left) || truth(&eval(b, s)?))),
        Op::Else => return if left.is_null() { eval(b, s) } else { Ok(left) },
        _ => {}
    }
    let right = eval(b, s)?;
    Ok(match op {
        Op::Same => Value::Bool(same(&left, &right)),
        Op::Other => Value::Bool(!same(&left, &right)),
        Op::Less | Op::Most | Op::More | Op::Least => {
            let Some(o) = order(&left, &right) else {
                return oops(format!("{} and {} cannot be compared.", big(kind(&left)), kind(&right)));
            };
            Value::Bool(match op {
                Op::Less => o.is_lt(),
                Op::Most => o.is_le(),
                Op::More => o.is_gt(),
                _ => o.is_ge(),
            })
        }
        Op::Add if left.is_string() || right.is_string() => {
            let text = show(&left) + &show(&right);
            if text.len() > LONG {
                return oops("This text is getting too long.".into());
            }
            Value::String(text)
        }
        Op::Add if left.is_array() && right.is_array() => {
            let (Value::Array(mut x), Value::Array(y)) = (left, right) else { return Ok(Value::Null) };
            s.burn(n, x.len() + y.len())?;
            x.extend(y);
            Value::Array(x)
        }
        _ => {
            let (Value::Number(x), Value::Number(y)) = (&left, &right) else {
                let odd = if left.is_number() { &right } else { &left };
                return oops(format!("{} is not a number, so there is nothing to work out.", big(kind(odd))));
            };
            let (Some(x), Some(y)) = (decimal(x), decimal(y)) else { return oops("This number is too big.".into()) };
            let done = match op {
                Op::Add => x.checked_add(y),
                Op::Sub => x.checked_sub(y),
                Op::Mul => x.checked_mul(y),
                Op::Div | Op::Rem if y.is_zero() => return oops("Nothing can be divided by zero.".into()),
                Op::Div => x.checked_div(y),
                _ => x.checked_rem(y),
            };
            match done {
                Some(d) => value(d),
                None => return oops("This number is too big.".into()),
            }
        }
    })
}

impl Text {
    /// The text with its holes filled. A text that is nothing but one hole keeps the value as it is.
    pub fn value(&self, s: &Scope) -> Result<Value, Oops> {
        if let [Part::Hole(n)] = &self.parts[..] {
            return eval(n, s);
        }
        Ok(Value::String(self.fill(s, &|_, v| show(v))?))
    }

    /// `write` says how the value of a part reads, and which part it is.
    pub fn fill(&self, s: &Scope, write: &dyn Fn(usize, &Value) -> String) -> Result<String, Oops> {
        let mut out = String::new();
        for (i, p) in self.parts.iter().enumerate() {
            match p {
                Part::Plain(t) => out += t,
                Part::Hole(n) => out += &write(i, &eval(n, s)?),
            }
            if out.len() > LONG {
                return Err(Oops::new("This text is getting too long.", 0, 0));
            }
        }
        Ok(out)
    }
}

pub(super) fn fields(all: Vec<(String, Value)>) -> Value {
    object(all)
}
