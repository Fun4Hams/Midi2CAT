// SPDX-License-Identifier: GPL-3.0-or-later
//! Small expression helpers: conditions (`when:`, `blink_when:`) and text
//! templates for displays.
//!
//! Conditions:
//! - `key` – true if the value is truthy
//! - `!key` – negation
//! - `key == value`, `!=`, `>`, `<`, `>=`, `<=` – value is a number or text
//!   (optionally in quotes)
//!
//! Templates: `{key}` or `{key:format}` with the formats `freq`
//! (`14.074.000`), `int`, `0`…`3` (decimals) and `db` (amplitude → dB).

use crate::state::{StateStore, Value};

pub fn eval_condition(expr: &str, state: &StateStore) -> bool {
    let expr = expr.trim();
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        if let Some((lhs, rhs)) = expr.split_once(op) {
            let lhs = lhs.trim();
            let rhs = rhs.trim().trim_matches('"').trim_matches('\'');
            let Some(v) = state.get(lhs) else {
                return op == "!=";
            };
            return compare(v, op, rhs);
        }
    }
    if let Some(key) = expr.strip_prefix('!') {
        return !state.get(key.trim()).map(Value::as_bool).unwrap_or(false);
    }
    state.get(expr).map(Value::as_bool).unwrap_or(false)
}

fn compare(v: &Value, op: &str, rhs: &str) -> bool {
    if let (Some(a), Ok(b)) = (v.as_f64(), rhs.parse::<f64>()) {
        if !matches!(v, Value::Text(_)) || rhs.parse::<f64>().is_ok() {
            return match op {
                "==" => a == b,
                "!=" => a != b,
                ">=" => a >= b,
                "<=" => a <= b,
                ">" => a > b,
                "<" => a < b,
                _ => false,
            };
        }
    }
    let a = v.to_string();
    match op {
        "==" => a.eq_ignore_ascii_case(rhs),
        "!=" => !a.eq_ignore_ascii_case(rhs),
        _ => false,
    }
}

/// Keys referenced by a template.
pub fn template_keys(template: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}') else {
            break;
        };
        let inner = &rest[start + 1..start + end];
        let key = inner.split(':').next().unwrap_or("").trim();
        if !key.is_empty() {
            keys.push(key.to_string());
        }
        rest = &rest[start + end + 1..];
    }
    keys
}

pub fn render_template(template: &str, state: &StateStore) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &rest[start + 1..start + end];
        let (key, fmt) = match inner.split_once(':') {
            Some((k, f)) => (k.trim(), Some(f.trim())),
            None => (inner.trim(), None),
        };
        out.push_str(&format_value(state.get(key), fmt));
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

pub fn format_value(v: Option<&Value>, fmt: Option<&str>) -> String {
    let Some(v) = v else { return "--".into() };
    match (fmt, v.as_f64()) {
        (Some("freq"), Some(n)) => crate::xtouch::format_frequency(n.max(0.0) as u64),
        (Some("int"), Some(n)) => format!("{}", n.round() as i64),
        (Some("db"), Some(n)) => {
            if n <= 0.0 {
                "-inf".into()
            } else {
                format!("{:.0}", 20.0 * n.log10())
            }
        }
        (Some(d), Some(n)) if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => {
            format!("{:.*}", (d.as_bytes()[0] - b'0') as usize, n)
        }
        _ => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> StateStore {
        let mut s = StateStore::default();
        s.set("var.layer", Value::Text("shift".into()));
        s.set("r.swr", Value::Number(2.5));
        s.set("r.nr", Value::Bool(true));
        s.set("r.freq", Value::Number(7_074_000.0));
        s
    }

    #[test]
    fn conditions() {
        let s = state();
        assert!(eval_condition(r#"var.layer == "shift""#, &s));
        assert!(eval_condition("var.layer != main", &s));
        assert!(eval_condition("r.swr > 2", &s));
        assert!(!eval_condition("r.swr <= 2", &s));
        assert!(eval_condition("r.nr", &s));
        assert!(!eval_condition("!r.nr", &s));
        assert!(!eval_condition("missing", &s));
        assert!(eval_condition("!missing", &s));
    }

    #[test]
    fn templates() {
        let s = state();
        assert_eq!(
            render_template("{r.freq:freq} {var.layer}", &s),
            "7.074.000 shift"
        );
        assert_eq!(render_template("SWR {r.swr:1}", &s), "SWR 2.5");
        assert_eq!(render_template("{nope}", &s), "--");
        assert_eq!(template_keys("{a.b:freq} x {c}"), vec!["a.b", "c"]);
    }
}
