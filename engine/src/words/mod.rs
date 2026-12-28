//! The small language between the curly brackets: `order.total * 1.05 > 500 and order.city == "Dubai"`.
//!
//! It can look at what is there and work something out. It cannot loop for ever, reach a file or open a line, and it counts
//! in decimals, so 0.1 + 0.2 is 0.3.

mod eval;
mod methods;
mod parse;

pub use eval::{SECRET, Scope, Values, near, show, truth, unseal};
pub use methods::METHODS;
pub use parse::{Node, Part, Text, What};

use serde_json::Value;

/// What is wrong, and where: byte positions in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oops {
    pub text: String,
    pub from: usize,
    pub to: usize,
}

impl Oops {
    pub(crate) fn new(text: impl Into<String>, from: usize, to: usize) -> Self {
        Self { text: text.into(), from, to }
    }
}

/// Something that can be worked out.
#[derive(Clone, Debug)]
pub struct Words {
    pub node: Node,
}

impl Words {
    pub fn read(text: &str) -> Result<Self, Oops> {
        Ok(Self { node: parse::expression(text)? })
    }

    pub fn work_out(&self, scope: &Scope) -> Result<Value, Oops> {
        eval::eval(&self.node, scope)
    }
}

/// Can this be kept in a journal? What is nested too deeply could be written down, and never be read again.
#[must_use]
pub fn fits(v: &Value) -> bool {
    fn look(v: &Value, deep: u32, left: &mut usize) -> bool {
        let weight = if let Value::String(s) = v { s.len() + 8 } else { 8 };
        let Some(rest) = left.checked_sub(weight).filter(|_| deep < 60) else { return false };
        *left = rest;
        match v {
            Value::Array(all) => all.iter().all(|x| look(x, deep + 1, left)),
            Value::Object(all) => all.iter().all(|(k, x)| {
                *left = left.saturating_sub(k.len());
                look(x, deep + 1, left)
            }),
            _ => true,
        }
    }
    look(v, 0, &mut (1 << 20))
}

/// The names that are looked up outside, with their places: `order` and `bank` in `order.total + bank.fee`.
#[must_use]
pub fn names(node: &Node) -> Vec<(String, usize, usize)> {
    let mut out = vec![];
    parse::roots(node, &mut vec![], &mut out);
    out
}
