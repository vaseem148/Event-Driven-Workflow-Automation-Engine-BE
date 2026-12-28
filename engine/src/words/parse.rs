use serde_json::{Map, Value};

use super::Oops;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Same,
    Other,
    Less,
    Most,
    More,
    Least,
    And,
    Or,
    Else,
}

#[derive(Clone, Debug)]
pub enum What {
    Fixed(Value),
    Name(String),
    Get(Box<Node>, String),
    At(Box<Node>, Box<Node>),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
    Not(Box<Node>),
    Minus(Box<Node>),
    Two(Op, Box<Node>, Box<Node>),
    If(Box<Node>, Box<Node>, Box<Node>),
    /// `now()`
    Call(String, Vec<Node>),
    /// `order.items.map(i => i.price)`
    Ask(Box<Node>, String, Vec<Node>),
    Each(String, Box<Node>),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub what: What,
    pub from: usize,
    pub to: usize,
    /// Steps down to the lowest node.
    deep: u32,
}

/// Somebody has to climb down to the bottom of an expression and back, and must not run out of rope.
const DEEP: u32 = 100;

impl What {
    fn inside(&self) -> Vec<&Node> {
        match self {
            Self::Fixed(_) | Self::Name(_) => vec![],
            Self::Get(a, _) | Self::Not(a) | Self::Minus(a) | Self::Each(_, a) => vec![a],
            Self::At(a, b) | Self::Two(_, a, b) => vec![a, b],
            Self::If(a, b, c) => vec![a, b, c],
            Self::List(all) | Self::Call(_, all) => all.iter().collect(),
            Self::Map(all) => all.iter().map(|x| &x.1).collect(),
            Self::Ask(a, _, all) => std::iter::once(&**a).chain(all).collect(),
        }
    }
}

impl Node {
    fn new(what: What, from: usize, to: usize) -> Result<Self, Oops> {
        let deep = 1 + what.inside().iter().map(|n| n.deep).max().unwrap_or(0);
        if deep > DEEP {
            return Err(Oops::new("This is too long. A station before this one could do a part of it.", from, to));
        }
        Ok(Self { what, from, to, deep })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(String),
    Text(String),
    Name(String),
    Sign(&'static str),
    End,
}

const SIGNS: [&str; 30] = [
    "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "<", ">", "+", "-", "*", "/", "%", "!", "?", ":", "(", ")", "[",
    "]", "{", "}", ",", ".", "=", "&", "|", ";",
];

fn lex(text: &str) -> Result<Vec<(Token, usize, usize)>, Oops> {
    let mut all = vec![];
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let from = at;
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        let token = if c.is_ascii_digit() {
            let rest = &text[at..];
            let mut end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            // "1.5", but not the dot in "1.max(2)".
            if rest[end..].starts_with('.') && rest[end + 1..].starts_with(|c: char| c.is_ascii_digit()) {
                let more = &rest[end + 1..];
                end += 1 + more.find(|c: char| !c.is_ascii_digit()).unwrap_or(more.len());
            }
            at += end;
            if text[at..].starts_with(|c: char| c.is_alphabetic() || c == '_') {
                return Err(Oops::new("A name cannot begin with a number.", from, at + 1));
            }
            Token::Number(rest[..end].to_owned())
        } else if c == '"' || c == '\'' || c == '`' {
            let mut out = String::new();
            let mut chars = text[at + 1..].char_indices();
            loop {
                let Some((i, x)) = chars.next() else {
                    return Err(Oops::new("The text has no end. It needs another quotation mark.", from, text.len()));
                };
                if x == c {
                    at += 1 + i + x.len_utf8();
                    break;
                }
                if x != '\\' {
                    out.push(x);
                    continue;
                }
                match chars.next() {
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, 't')) => out.push('\t'),
                    Some((_, x)) => out.push(x),
                    None => return Err(Oops::new("The text has no end.", from, text.len())),
                }
            }
            Token::Text(out)
        } else if c.is_alphabetic() || c == '_' {
            let rest = &text[at..];
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            at += end;
            Token::Name(rest[..end].to_owned())
        } else if let Some(sign) = SIGNS.iter().find(|s| text[at..].starts_with(**s)) {
            at += sign.len();
            Token::Sign(sign)
        } else {
            return Err(Oops::new(format!("“{c}” has no meaning here."), at, at + c.len_utf8()));
        };
        all.push((token, from, at));
    }
    all.push((Token::End, text.len(), text.len()));
    Ok(all)
}

struct Reader {
    all: Vec<(Token, usize, usize)>,
    at: usize,
    deep: u32,
}

/// Which one binds stronger.
fn binary(t: &Token) -> Option<(Op, u8)> {
    Some(match t {
        Token::Sign("??") => (Op::Else, 1),
        Token::Sign("||") => (Op::Or, 2),
        Token::Name(n) if n == "or" => (Op::Or, 2),
        Token::Sign("&&") => (Op::And, 3),
        Token::Name(n) if n == "and" => (Op::And, 3),
        Token::Sign("==") => (Op::Same, 4),
        Token::Sign("!=") => (Op::Other, 4),
        Token::Sign("<") => (Op::Less, 5),
        Token::Sign("<=") => (Op::Most, 5),
        Token::Sign(">") => (Op::More, 5),
        Token::Sign(">=") => (Op::Least, 5),
        Token::Sign("+") => (Op::Add, 6),
        Token::Sign("-") => (Op::Sub, 6),
        Token::Sign("*") => (Op::Mul, 7),
        Token::Sign("/") => (Op::Div, 7),
        Token::Sign("%") => (Op::Rem, 7),
        _ => return None,
    })
}

impl Reader {
    fn see(&self) -> &Token {
        &self.all[self.at].0
    }
    fn from(&self) -> usize {
        self.all[self.at].1
    }
    /// Where the last token ended.
    fn end(&self) -> usize {
        self.all[self.at.saturating_sub(1)].2
    }
    fn take(&mut self) -> Token {
        let t = self.all[self.at].0.clone();
        self.at = (self.at + 1).min(self.all.len() - 1);
        t
    }
    fn is(&mut self, sign: &str) -> bool {
        let yes = matches!(self.see(), Token::Sign(s) if *s == sign);
        if yes {
            self.take();
        }
        yes
    }
    fn need(&mut self, sign: &str, for_what: &str) -> Result<(), Oops> {
        if self.is(sign) {
            return Ok(());
        }
        Err(self.surprise(&format!("Here should be “{sign}” {for_what}.")))
    }
    /// Points at the next token, or at the last one if there is no more.
    fn surprise(&self, text: &str) -> Oops {
        let last = *self.see() == Token::End && self.at > 0;
        let (_, from, to) = &self.all[if last { self.at - 1 } else { self.at }];
        Oops::new(text, *from, *to)
    }

    fn whole(&mut self) -> Result<Node, Oops> {
        self.deep += 1;
        if self.deep > 60 {
            return Err(self.surprise("This is nested too deeply."));
        }
        let from = self.from();
        let test = self.level(0)?;
        let node = if self.is("?") {
            let yes = self.whole()?;
            self.need(":", "and what to take otherwise")?;
            let no = self.whole()?;
            Node::new(What::If(test.into(), yes.into(), no.into()), from, self.end())?
        } else {
            test
        };
        self.deep -= 1;
        Ok(node)
    }

    fn level(&mut self, least: u8) -> Result<Node, Oops> {
        let mut left = self.one()?;
        while let Some((op, level)) = binary(self.see()).filter(|b| b.1 > least) {
            self.take();
            let right = self.level(level)?;
            let (from, to) = (left.from, right.to);
            left = Node::new(What::Two(op, left.into(), right.into()), from, to)?;
        }
        Ok(left)
    }

    fn one(&mut self) -> Result<Node, Oops> {
        let from = self.from();
        self.deep += 1;
        if self.deep > 60 {
            return Err(self.surprise("This is nested too deeply."));
        }
        let not = matches!(self.see(), Token::Name(n) if n == "not");
        let made = if not || matches!(self.see(), Token::Sign("!")) {
            self.take();
            // "not a == b" means not (a == b), "!a == b" does not.
            let of = if not { self.level(3)? } else { self.one()? };
            let to = of.to;
            Node::new(What::Not(of.into()), from, to)?
        } else if self.is("-") {
            let of = self.one()?;
            let to = of.to;
            Node::new(What::Minus(of.into()), from, to)?
        } else {
            let first = self.first()?;
            self.after(first)?
        };
        self.deep -= 1;
        Ok(made)
    }

    fn first(&mut self) -> Result<Node, Oops> {
        let from = self.from();
        let what = match self.take() {
            Token::Number(n) => {
                let v =
                    super::eval::number(&n).ok_or_else(|| Oops::new("This number is too long.", from, self.end()))?;
                What::Fixed(super::eval::value(v))
            }
            Token::Text(t) => What::Fixed(Value::String(t)),
            Token::Name(n) => match n.as_str() {
                "true" => What::Fixed(Value::Bool(true)),
                "false" => What::Fixed(Value::Bool(false)),
                "null" | "nothing" => What::Fixed(Value::Null),
                _ if self.is("(") => What::Call(n, self.list(")")?),
                _ => What::Name(n),
            },
            Token::Sign("(") => {
                let mut inside = self.whole()?;
                self.need(")", "to close the bracket")?;
                (inside.from, inside.to) = (from, self.end());
                return Ok(inside);
            }
            Token::Sign("[") => What::List(self.list("]")?),
            Token::Sign("{") => {
                let mut all = vec![];
                while !self.is("}") {
                    let key_at = self.from();
                    let key = match self.take() {
                        Token::Name(n) | Token::Text(n) | Token::Number(n) => n,
                        _ => return Err(Oops::new("Here should be the name of a field.", key_at, self.end())),
                    };
                    // { total } is short for { total: total }
                    let value = if self.is(":") {
                        self.whole()?
                    } else {
                        Node::new(What::Name(key.clone()), key_at, self.end())?
                    };
                    all.push((key, value));
                    if !self.is(",") {
                        self.need("}", "or a comma")?;
                        break;
                    }
                }
                What::Map(all)
            }
            Token::Sign("=") => return Err(Oops::new("Two signs compare: ==", from, self.end())),
            Token::End => return Err(self.surprise("Something is missing here.")),
            _ => return Err(Oops::new("This does not belong here.", from, self.end())),
        };
        Node::new(what, from, self.end())
    }

    /// `.price`, `[0]` and `.map(…)`, as many as there are.
    fn after(&mut self, mut node: Node) -> Result<Node, Oops> {
        let from = node.from;
        loop {
            if self.is(".") {
                let (Token::Name(name) | Token::Number(name)) = self.see().clone() else {
                    return Err(self.surprise("After the dot comes a name."));
                };
                self.take();
                let what = if self.is("(") {
                    What::Ask(node.into(), name, self.list(")")?)
                } else {
                    What::Get(node.into(), name)
                };
                node = Node::new(what, from, self.end())?;
            } else if self.is("[") {
                let inside = self.whole()?;
                self.need("]", "to close the bracket")?;
                node = Node::new(What::At(node.into(), inside.into()), from, self.end())?;
            } else {
                return Ok(node);
            }
        }
    }

    fn list(&mut self, end: &str) -> Result<Vec<Node>, Oops> {
        let mut all = vec![];
        while !self.is(end) {
            let from = self.from();
            // i => i.price
            let arrow = matches!(self.see(), Token::Name(_))
                && self.all.get(self.at + 1).is_some_and(|t| t.0 == Token::Sign("=>"));
            if let (true, Token::Name(name)) = (arrow, self.see().clone()) {
                self.take();
                self.take();
                let inside = self.whole()?;
                let to = inside.to;
                all.push(Node::new(What::Each(name, inside.into()), from, to)?);
            } else {
                all.push(self.whole()?);
            }
            if !self.is(",") {
                self.need(end, "or a comma")?;
                break;
            }
        }
        Ok(all)
    }
}

pub fn expression(text: &str) -> Result<Node, Oops> {
    if text.len() > 8_000 {
        return Err(Oops::new("This is too long.", 0, text.len()));
    }
    let mut r = Reader { all: lex(text)?, at: 0, deep: 0 };
    let node = r.whole()?;
    if *r.see() == Token::End {
        return Ok(node);
    }
    Err(match r.see() {
        Token::Sign("=") => r.surprise("Two signs compare: =="),
        Token::Sign("&") => r.surprise("Write “and”, or two of them: &&"),
        Token::Sign("|") => r.surprise("Write “or”, or two of them: ||"),
        _ => r.surprise("Before this, something is missing: a sign like + or “and”."),
    })
}

pub fn roots(n: &Node, own: &mut Vec<String>, out: &mut Vec<(String, usize, usize)>) {
    match &n.what {
        What::Name(name) if !own.contains(name) => out.push((name.clone(), n.from, n.to)),
        What::Each(name, inside) => {
            own.push(name.clone());
            roots(inside, own, out);
            own.pop();
        }
        what => what.inside().into_iter().for_each(|x| roots(x, own, out)),
    }
}

/// A text with holes: `Hello {{ order.name }}`.
#[derive(Clone, Debug)]
pub struct Text {
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug)]
pub enum Part {
    Plain(String),
    Hole(Node),
}

impl Text {
    pub fn read(text: &str) -> Result<Self, Oops> {
        let mut parts = vec![];
        let mut at = 0;
        while let Some(open) = text[at..].find("{{").map(|i| at + i) {
            if open > at {
                parts.push(Part::Plain(text[at..open].to_owned()));
            }
            let start = open + 2;
            let end = close(&text[start..])
                .map(|i| start + i)
                .ok_or_else(|| Oops::new("These brackets are never closed. They need }}.", open, text.len()))?;
            let inside = &text[start..end];
            let node = expression(inside).map_err(|o| Oops::new(o.text, start + o.from, start + o.to))?;
            parts.push(Part::Hole(moved(node, start)));
            at = end + 2;
        }
        if at < text.len() {
            parts.push(Part::Plain(text[at..].to_owned()));
        }
        Ok(Self { parts })
    }

    pub fn holes(&self) -> impl Iterator<Item = &Node> {
        self.parts.iter().filter_map(|p| if let Part::Hole(n) = p { Some(n) } else { None })
    }
}

/// The end of a hole. `}}` in a text or at the end of an object does not count.
fn close(text: &str) -> Option<usize> {
    let (mut quote, mut deep, mut skip) = (None, 0, false);
    for (i, c) in text.char_indices() {
        match (quote, c) {
            _ if skip => skip = false,
            (Some(_), '\\') => skip = true,
            (Some(q), c) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '{') => deep += 1,
            (None, '}') if deep > 0 => deep -= 1,
            (None, '}') if text[i..].starts_with("}}") => return Some(i),
            _ => {}
        }
    }
    None
}

/// Positions count from the beginning of the whole text.
fn moved(mut n: Node, by: usize) -> Node {
    n.from += by;
    n.to += by;
    let one = |b: Box<Node>| Box::new(moved(*b, by));
    let all = |v: Vec<Node>| v.into_iter().map(|x| moved(x, by)).collect();
    n.what = match n.what {
        What::Get(a, s) => What::Get(one(a), s),
        What::At(a, b) => What::At(one(a), one(b)),
        What::List(v) => What::List(all(v)),
        What::Map(v) => What::Map(v.into_iter().map(|(k, x)| (k, moved(x, by))).collect()),
        What::Not(a) => What::Not(one(a)),
        What::Minus(a) => What::Minus(one(a)),
        What::Two(op, a, b) => What::Two(op, one(a), one(b)),
        What::If(a, b, c) => What::If(one(a), one(b), one(c)),
        What::Call(s, v) => What::Call(s, all(v)),
        What::Ask(a, s, v) => What::Ask(one(a), s, all(v)),
        What::Each(s, a) => What::Each(s, one(a)),
        same => same,
    };
    n
}

/// A list of fields becomes an object, in the same order.
pub fn object(all: impl IntoIterator<Item = (String, Value)>) -> Value {
    Value::Object(all.into_iter().collect::<Map<_, _>>())
}
