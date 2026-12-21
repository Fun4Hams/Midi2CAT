// SPDX-License-Identifier: GPL-3.0-or-later
//! Formulas: small calculations in a profile. A text that starts with `=`
//! is a formula wherever a value, a condition or a display text is written:
//!
//! ```yaml
//! action: { set: { key: radio.ftx1.rx1.vfo.a.freq, value: "= {radio.thetis.rx1.vfo.a.freq} + 455000" } }
//! when: "= {radio.ftx1.tx.swr} > 2 and {radio.ftx1.tx.ptt}"
//! text: "{= {radio.ftx1.rx1.vfo.a.freq} / 1000 :1} kHz"
//! sync: [ { from: radio.ic9700.rx1.vfo.a.freq, to: radio.thetis.rx1.vfo.a.freq, formula: "= value - 116000000" } ]
//! ```
//!
//! - Numbers (`3.5`, `1e6`), text in quotes (`"USB"`), `true`, `false`.
//! - `{key}`: the current value of a state key (`$name` works inside).
//!   `value`: the incoming value (a fader's position, the synced value).
//! - `+ - * / %` and `^` (power), comparisons `== != < > <= >=` (text is
//!   compared without case), `and`/`&&`, `or`/`||`, `not`/`!`, parentheses.
//!   `+` joins text when one side is text.
//! - Functions: `min(a, b, …)`, `max(…)`, `abs`, `round(x)` / `round(x, d)`,
//!   `floor`, `ceil`, `trunc`, `sqrt`, `log10`, `ln`, `exp`,
//!   `clamp(x, lo, hi)`, `if(cond, a, b)`, `db(x)` (20·log10), `number(x)`,
//!   `text(x)`, `has(key)` (whether a key has a value).
//!
//! A formula that uses a key without a value gives no result: a condition
//! is then false, a display shows `--`, and a `set` does nothing.

use crate::expr::resolve_vars;
use crate::state::{StateStore, Value};

/// Whether a text is a formula (starts with `=`).
pub fn is_formula(text: &str) -> bool {
    text.trim_start().starts_with('=')
}

fn body(text: &str) -> &str {
    let t = text.trim_start();
    t.strip_prefix('=').unwrap_or(t)
}

/// Check a formula without running it.
pub fn check(text: &str) -> Result<(), String> {
    parse(body(text)).map(|_| ())
}

/// The keys a formula reads (for updating displays when they change).
pub fn keys(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(e) = parse(body(text)) {
        e.keys(&mut out);
    }
    out
}

/// Evaluate a formula. `value` is the incoming value, if any.
pub fn eval(text: &str, state: &StateStore, value: Option<&Value>) -> Result<Value, String> {
    let e = parse(body(text))?;
    e.eval(&Env { state, value })
}

/// A formula as a condition: true when its result is truthy.
pub fn truthy(text: &str, state: &StateStore) -> bool {
    eval(text, state, None).is_ok_and(|v| v.as_bool())
}

struct Env<'a> {
    state: &'a StateStore,
    value: Option<&'a Value>,
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Num(f64),
    Text(String),
    Bool(bool),
    Key(String),
    Incoming,
    Unary(char, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

impl Expr {
    fn keys(&self, out: &mut Vec<String>) {
        match self {
            Expr::Key(k) => out.push(k.clone()),
            Expr::Unary(_, e) => e.keys(out),
            Expr::Binary(_, a, b) => {
                a.keys(out);
                b.keys(out);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.keys(out)),
            _ => {}
        }
    }

    fn eval(&self, env: &Env) -> Result<Value, String> {
        Ok(match self {
            Expr::Num(n) => Value::Number(*n),
            Expr::Text(t) => Value::Text(t.clone()),
            Expr::Bool(b) => Value::Bool(*b),
            Expr::Key(k) => {
                let k = resolve_vars(k, env.state);
                env.state
                    .get(&k)
                    .cloned()
                    .ok_or_else(|| format!("{k} has no value"))?
            }
            Expr::Incoming => env
                .value
                .cloned()
                .ok_or_else(|| "`value` is only known in a set or a sync rule".to_string())?,
            Expr::Unary('-', e) => Value::Number(-num(&e.eval(env)?)?),
            Expr::Unary(_, e) => Value::Bool(!e.eval(env)?.as_bool()),
            Expr::Binary(op, a, b) => {
                // and / or only look at the right side when needed.
                if *op == "and" {
                    return Ok(Value::Bool(
                        a.eval(env)?.as_bool() && b.eval(env)?.as_bool(),
                    ));
                }
                if *op == "or" {
                    return Ok(Value::Bool(
                        a.eval(env)?.as_bool() || b.eval(env)?.as_bool(),
                    ));
                }
                binary(op, a.eval(env)?, b.eval(env)?)?
            }
            Expr::Call(f, args) => call(f, args, env)?,
        })
    }
}

fn num(v: &Value) -> Result<f64, String> {
    match v {
        Value::Text(t) => t
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("'{t}' is not a number")),
        _ => v.as_f64().ok_or_else(|| "not a number".to_string()),
    }
}

fn binary(op: &str, a: Value, b: Value) -> Result<Value, String> {
    let texts = matches!(a, Value::Text(_)) || matches!(b, Value::Text(_));
    let both_numbers = num(&a).is_ok() && num(&b).is_ok();
    Ok(match op {
        "+" if texts && !both_numbers => Value::Text(format!("{a}{b}")),
        "==" | "!=" if texts && !both_numbers => {
            let eq = a.to_string().eq_ignore_ascii_case(&b.to_string());
            Value::Bool(eq == (op == "=="))
        }
        _ => {
            let (x, y) = (num(&a)?, num(&b)?);
            match op {
                "+" => Value::Number(x + y),
                "-" => Value::Number(x - y),
                "*" => Value::Number(x * y),
                "/" if y == 0.0 => return Err("division by zero".into()),
                "/" => Value::Number(x / y),
                "%" if y == 0.0 => return Err("division by zero".into()),
                "%" => Value::Number(x.rem_euclid(y)),
                "^" => Value::Number(x.powf(y)),
                "==" => Value::Bool(x == y),
                "!=" => Value::Bool(x != y),
                "<" => Value::Bool(x < y),
                ">" => Value::Bool(x > y),
                "<=" => Value::Bool(x <= y),
                ">=" => Value::Bool(x >= y),
                _ => return Err(format!("unknown operator {op}")),
            }
        }
    })
}

const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("min", 1, usize::MAX),
    ("max", 1, usize::MAX),
    ("abs", 1, 1),
    ("round", 1, 2),
    ("floor", 1, 1),
    ("ceil", 1, 1),
    ("trunc", 1, 1),
    ("sqrt", 1, 1),
    ("log10", 1, 1),
    ("ln", 1, 1),
    ("exp", 1, 1),
    ("clamp", 3, 3),
    ("if", 3, 3),
    ("db", 1, 1),
    ("number", 1, 1),
    ("text", 1, 1),
    ("has", 1, 1),
];

fn call(f: &str, args: &[Expr], env: &Env) -> Result<Value, String> {
    // These do not evaluate every argument.
    match f {
        "if" => {
            let c = args[0].eval(env)?.as_bool();
            return args[if c { 1 } else { 2 }].eval(env);
        }
        "has" => return Ok(Value::Bool(args[0].eval(env).is_ok())),
        "text" => return Ok(Value::Text(args[0].eval(env)?.to_string())),
        _ => {}
    }
    let v: Vec<f64> = args
        .iter()
        .map(|a| a.eval(env).and_then(|x| num(&x)))
        .collect::<Result<_, _>>()?;
    let x = v[0];
    let r = match f {
        "min" => v.iter().copied().fold(f64::INFINITY, f64::min),
        "max" => v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        "abs" => x.abs(),
        "round" => {
            let p = 10f64.powi(v.get(1).copied().unwrap_or(0.0) as i32);
            (x * p).round() / p
        }
        "floor" => x.floor(),
        "ceil" => x.ceil(),
        "trunc" => x.trunc(),
        "sqrt" => x.sqrt(),
        "log10" => x.log10(),
        "ln" => x.ln(),
        "exp" => x.exp(),
        "clamp" => x.max(v[1]).min(v[2]),
        "db" => 20.0 * x.log10(),
        "number" => x,
        _ => return Err(format!("unknown function {f}")),
    };
    if r.is_nan() {
        return Err(format!("{f}() has no result here"));
    }
    Ok(Value::Number(r))
}

// ---------------------------------------------------------------- parser

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Text(String),
    Key(String),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
}

fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            // 1e6, 2.5e-3
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                let mut j = i + 1;
                if j < c.len() && (c[j] == '+' || c[j] == '-') {
                    j += 1;
                }
                if j < c.len() && c[j].is_ascii_digit() {
                    i = j;
                    while i < c.len() && c[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let t: String = c[start..i].iter().collect();
            out.push(Tok::Num(
                t.parse().map_err(|_| format!("'{t}' is not a number"))?,
            ));
            continue;
        }
        if ch == '"' || ch == '\'' {
            let end = c[i + 1..]
                .iter()
                .position(|&x| x == ch)
                .ok_or("text without its closing quote")?;
            out.push(Tok::Text(c[i + 1..i + 1 + end].iter().collect()));
            i += end + 2;
            continue;
        }
        if ch == '{' {
            let end = c[i + 1..]
                .iter()
                .position(|&x| x == '}')
                .ok_or("'{' without '}'")?;
            let k: String = c[i + 1..i + 1 + end]
                .iter()
                .collect::<String>()
                .trim()
                .to_string();
            if k.is_empty() {
                return Err("empty {} (write a key inside, e.g. {radio.x.rx1.vfo.a.freq})".into());
            }
            out.push(Tok::Key(k));
            i += end + 2;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            let w: String = c[start..i].iter().collect();
            match w.to_ascii_lowercase().as_str() {
                "and" => out.push(Tok::Op("and")),
                "or" => out.push(Tok::Op("or")),
                "not" => out.push(Tok::Op("!")),
                _ => out.push(Tok::Ident(w)),
            }
            continue;
        }
        let two: String = c[i..(i + 2).min(c.len())].iter().collect();
        let op2 = ["==", "!=", "<=", ">=", "&&", "||"]
            .into_iter()
            .find(|o| *o == two);
        if let Some(o) = op2 {
            out.push(Tok::Op(match o {
                "&&" => "and",
                "||" => "or",
                o => o,
            }));
            i += 2;
            continue;
        }
        let tok = match ch {
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            ',' => Tok::Comma,
            '+' => Tok::Op("+"),
            '-' => Tok::Op("-"),
            '*' => Tok::Op("*"),
            '/' => Tok::Op("/"),
            '%' => Tok::Op("%"),
            '^' => Tok::Op("^"),
            '<' => Tok::Op("<"),
            '>' => Tok::Op(">"),
            '!' => Tok::Op("!"),
            '=' => return Err("use == to compare".into()),
            _ => return Err(format!("unexpected '{ch}'")),
        };
        out.push(tok);
        i += 1;
    }
    Ok(out)
}

fn parse(s: &str) -> Result<Expr, String> {
    let toks = lex(s)?;
    if toks.is_empty() {
        return Err("the formula is empty".into());
    }
    let mut p = Parser { t: toks, i: 0 };
    let e = p.expr(0)?;
    if p.i < p.t.len() {
        return Err(format!("unexpected {} after the end", describe(&p.t[p.i])));
    }
    Ok(e)
}

struct Parser {
    t: Vec<Tok>,
    i: usize,
}

/// Binary operators from loosest to tightest.
const LEVELS: &[&[&str]] = &[
    &["or"],
    &["and"],
    &["==", "!=", "<", ">", "<=", ">="],
    &["+", "-"],
    &["*", "/", "%"],
];

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    fn expr(&mut self, level: usize) -> Result<Expr, String> {
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut lhs = self.expr(level + 1)?;
        while let Some(Tok::Op(op)) = self.peek() {
            let op = *op;
            if !LEVELS[level].contains(&op) {
                break;
            }
            self.i += 1;
            let rhs = self.expr(level + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(Tok::Op("-")) => {
                self.i += 1;
                Ok(Expr::Unary('-', Box::new(self.unary()?)))
            }
            Some(Tok::Op("!")) => {
                self.i += 1;
                Ok(Expr::Unary('!', Box::new(self.unary()?)))
            }
            Some(Tok::Op("+")) => {
                self.i += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }

    fn power(&mut self) -> Result<Expr, String> {
        let base = self.primary()?;
        if self.peek() == Some(&Tok::Op("^")) {
            self.i += 1;
            // Right-assoc, and -x^2 = -(x^2) via unary above.
            let exp = self.unary()?;
            return Ok(Expr::Binary("^", Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let Some(tok) = self.t.get(self.i).cloned() else {
            return Err("the formula ends too early".into());
        };
        self.i += 1;
        match tok {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Text(t) => Ok(Expr::Text(t)),
            Tok::Key(k) => Ok(Expr::Key(k)),
            Tok::LParen => {
                let e = self.expr(0)?;
                if self.peek() != Some(&Tok::RParen) {
                    return Err("'(' without ')'".into());
                }
                self.i += 1;
                Ok(e)
            }
            Tok::Ident(w) => {
                let lw = w.to_ascii_lowercase();
                if self.peek() == Some(&Tok::LParen) {
                    self.i += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.expr(0)?);
                            match self.peek() {
                                Some(Tok::Comma) => self.i += 1,
                                Some(Tok::RParen) => break,
                                _ => return Err(format!("{w}(…: ',' or ')' expected")),
                            }
                        }
                    }
                    self.i += 1;
                    let Some((_, lo, hi)) = FUNCTIONS.iter().find(|(n, _, _)| *n == lw) else {
                        return Err(format!(
                            "unknown function {w}() (known: {})",
                            FUNCTIONS.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")
                        ));
                    };
                    if args.len() < *lo || args.len() > *hi {
                        return Err(format!("{w}() takes {}", arity(*lo, *hi)));
                    }
                    if lw == "has" && !matches!(args[0], Expr::Key(_)) {
                        return Err("has() takes a {key}".into());
                    }
                    return Ok(Expr::Call(lw, args));
                }
                match lw.as_str() {
                    "value" => Ok(Expr::Incoming),
                    "true" | "on" => Ok(Expr::Bool(true)),
                    "false" | "off" => Ok(Expr::Bool(false)),
                    "pi" => Ok(Expr::Num(std::f64::consts::PI)),
                    _ => Err(format!(
                        "'{w}': write keys in braces, e.g. {{{w}}}, and text in quotes"
                    )),
                }
            }
            other => Err(format!("{} where a value was expected", describe(&other))),
        }
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Num(n) => format!("number {n}"),
        Tok::Text(s) => format!("text \"{s}\""),
        Tok::Key(k) => format!("{{{k}}}"),
        Tok::Ident(w) => format!("'{w}'"),
        Tok::Op(o) => format!("'{o}'"),
        Tok::LParen => "'('".into(),
        Tok::RParen => "')'".into(),
        Tok::Comma => "','".into(),
    }
}

fn arity(lo: usize, hi: usize) -> String {
    match (lo, hi) {
        (1, usize::MAX) => "one or more values".into(),
        (a, b) if a == b => format!("{a} value{}", if a == 1 { "" } else { "s" }),
        (a, b) => format!("{a} or {b} values"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> StateStore {
        let mut s = StateStore::default();
        s.set("radio.a.freq", Value::Number(7_074_000.0));
        s.set("radio.a.mode", Value::Text("USB".into()));
        s.set("radio.a.swr", Value::Number(2.4));
        s.set("radio.a.ptt", Value::Bool(true));
        s.set("var.radio", Value::Text("a".into()));
        s
    }

    fn ev(f: &str) -> Value {
        eval(f, &st(), Some(&Value::Number(0.5))).unwrap()
    }

    #[test]
    fn arithmetic() {
        assert_eq!(ev("= 1 + 2 * 3"), Value::Number(7.0));
        assert_eq!(ev("=(1 + 2) * 3"), Value::Number(9.0));
        assert_eq!(ev("= -2 ^ 2"), Value::Number(-4.0));
        assert_eq!(ev("= 2 ^ 3 ^ 2"), Value::Number(512.0));
        assert_eq!(ev("= 7 % 3"), Value::Number(1.0));
        assert_eq!(ev("= 1e6 / 4"), Value::Number(250000.0));
        assert_eq!(ev("= {radio.a.freq} + 455000"), Value::Number(7_529_000.0));
        assert_eq!(ev("= {radio.$radio.freq} / 1000"), Value::Number(7074.0));
        assert_eq!(ev("= value * 100"), Value::Number(50.0));
    }

    #[test]
    fn functions() {
        assert_eq!(ev("= round({radio.a.swr})"), Value::Number(2.0));
        assert_eq!(ev("= round(2.456, 1)"), Value::Number(2.5));
        assert_eq!(ev("= clamp(150, 0, 100)"), Value::Number(100.0));
        assert_eq!(ev("= max(1, 5, 3) - min(4, 2)"), Value::Number(3.0));
        assert_eq!(ev("= if({radio.a.ptt}, 1, 2)"), Value::Number(1.0));
        assert_eq!(ev("= has({radio.a.nothing})"), Value::Bool(false));
        assert_eq!(ev("= floor({radio.a.freq} / 1e6)"), Value::Number(7.0));
    }

    #[test]
    fn comparisons_and_text() {
        assert_eq!(
            ev("= {radio.a.swr} > 2 and {radio.a.ptt}"),
            Value::Bool(true)
        );
        assert_eq!(
            ev("= {radio.a.swr} > 3 || not {radio.a.ptt}"),
            Value::Bool(false)
        );
        assert_eq!(ev("= {radio.a.mode} == \"usb\""), Value::Bool(true));
        assert_eq!(
            ev("= \"F: \" + {radio.a.freq}"),
            Value::Text("F: 7074000".into())
        );
        assert!(truthy("= {radio.a.swr} >= 2.4", &st()));
        assert!(!truthy("= {radio.a.missing} > 1", &st()));
    }

    #[test]
    fn errors() {
        for bad in [
            "= 1 +",
            "= (1",
            "= foo(1)",
            "= radio.a.freq",
            "= 1 = 2",
            "= round()",
            "= {}",
            "=",
            "= \"x",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert!(eval("= 1 / 0", &st(), None).is_err());
        assert!(eval("= value", &st(), None).is_err());
        assert!(eval("= {radio.a.missing}", &st(), None).is_err());
    }

    #[test]
    fn keys_used() {
        assert_eq!(
            keys("= {radio.a.freq} + if({x.y}, 1, {z})"),
            vec!["radio.a.freq", "x.y", "z"]
        );
    }
}
