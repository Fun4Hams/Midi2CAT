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
//! `{= formula}` or `{= formula :format}` shows a calculated value.
//!
//! A condition that starts with `=` is a formula (see `formula`), e.g.
//! `= {radio.x.tx.swr} > 2 and {radio.x.tx.ptt}`.
//!
//! Selector variables: `$name` in a key, condition or template stands for
//! the value of `var.name`, e.g. `radio.$radio.rx1.vfo.a.freq` with
//! `var.radio = thetis` is `radio.thetis.rx1.vfo.a.freq`. That is how one set
//! of controls follows the radio picked with a selector button.

use crate::state::{StateStore, Value};
use std::borrow::Cow;

fn is_var_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Names of the selector variables (`$name`) used in a text.
pub fn selector_vars(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find('$') {
        rest = &rest[i + 1..];
        let end = rest.find(|c| !is_var_char(c)).unwrap_or(rest.len());
        if end > 0 && !out.iter().any(|n| n == &rest[..end]) {
            out.push(rest[..end].to_string());
        }
        rest = &rest[end..];
    }
    out
}

/// Replace every `$name` by the value of `var.name`. A variable without a
/// value is left as it is, so the result still contains `$`.
pub fn resolve_vars<'a>(text: &'a str, state: &StateStore) -> Cow<'a, str> {
    if !text.contains('$') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(|c| !is_var_char(c)).unwrap_or(after.len());
        let name = &after[..end];
        match state
            .get(&format!("var.{name}"))
            .filter(|_| !name.is_empty())
        {
            Some(v) => out.push_str(&v.to_string()),
            None => {
                out.push('$');
                out.push_str(name);
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

pub fn eval_condition(expr: &str, state: &StateStore) -> bool {
    let expr = expr.trim();
    if crate::formula::is_formula(expr) {
        return crate::formula::truthy(expr, state);
    }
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

/// Keys a condition reads.
pub fn condition_keys(cond: &str) -> Vec<String> {
    if crate::formula::is_formula(cond) {
        return crate::formula::keys(cond);
    }
    let c = cond.trim().trim_start_matches('!');
    let end = c.find(|ch: char| "=!<> ".contains(ch)).unwrap_or(c.len());
    vec![c[..end].to_string()]
}

/// The `{…}` parts of a template: (text before, inner, rest). Braces inside
/// a `{= formula}` are matched, so `{= {a} + {b}}` is one part.
/// A state key such as `radio.sdr.rx1.mode` or `var.light1`.
fn is_key(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-$".contains(c))
}

fn next_part(t: &str) -> Option<(&str, &str, &str)> {
    let start = t.find('{')?;
    let mut depth = 0;
    let mut quote: Option<char> = None;
    for (i, ch) in t[start..].char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '{') => depth += 1,
            (None, '}') => {
                depth -= 1;
                if depth == 0 {
                    let end = start + i;
                    return Some((&t[..start], &t[start + 1..end], &t[end + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// A formula part `= expr :fmt`: the formula and its format, if the text
/// after the last ':' outside braces and quotes is a known format.
fn split_formula(inner: &str) -> (&str, Option<&str>) {
    let mut depth = 0;
    let mut quote: Option<char> = None;
    let mut last = None;
    for (i, ch) in inner.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '{') => depth += 1,
            (None, '}') => depth -= 1,
            (None, ':') if depth == 0 => last = Some(i),
            _ => {}
        }
    }
    if let Some(i) = last {
        let f = inner[i + 1..].trim();
        let known = matches!(f, "freq" | "int" | "db")
            || (f.len() == 1 && f.as_bytes()[0].is_ascii_digit());
        if known {
            return (&inner[..i], Some(f));
        }
    }
    (inner, None)
}

/// Keys referenced by a template.
pub fn template_keys(template: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = template;
    while let Some((_, inner, after)) = next_part(rest) {
        if crate::formula::is_formula(inner) {
            keys.extend(crate::formula::keys(split_formula(inner).0));
        } else {
            let key = inner.split(':').next().unwrap_or("").trim();
            if !key.is_empty() {
                keys.push(key.to_string());
            }
        }
        rest = after;
    }
    keys
}

/// Check the formulas in a template.
pub fn check_template(template: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some((_, inner, after)) = next_part(rest) {
        if crate::formula::is_formula(inner) {
            crate::formula::check(split_formula(inner).0)?;
        }
        rest = after;
    }
    Ok(())
}

pub fn render_template(template: &str, state: &StateStore) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, inner, after)) = next_part(rest) {
        out.push_str(before);
        if crate::formula::is_formula(inner) {
            let (f, fmt) = split_formula(inner);
            let v = crate::formula::eval(f, state, None).ok();
            out.push_str(&format_value(v.as_ref(), fmt));
        } else {
            let (key, fmt) = match inner.split_once(':') {
                Some((k, f)) => (k.trim(), Some(f.trim())),
                None => (inner.trim(), None),
            };
            if is_key(key) {
                out.push_str(&format_value(state.get(key), fmt));
            } else {
                // Not a placeholder, e.g. a JSON object in an HTTP body:
                // keep the braces, fill in placeholders inside.
                out.push('{');
                out.push_str(&render_template(inner, state));
                out.push('}');
            }
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

pub fn format_value(v: Option<&Value>, fmt: Option<&str>) -> String {
    let Some(v) = v else { return "--".into() };
    // `true` / `false`, e.g. for a URL query that wants a boolean.
    if fmt == Some("bool") {
        return v.as_bool().to_string();
    }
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
    fn json_braces_stay() {
        let mut st = state();
        st.set("var.dim", Value::Number(42.4));
        assert_eq!(
            render_template(
                r#"{"entity_id": "light.x", "brightness_pct": {var.dim:int}}"#,
                &st
            ),
            r#"{"entity_id": "light.x", "brightness_pct": 42}"#
        );
        assert_eq!(render_template(r#"{"on": true}"#, &st), r#"{"on": true}"#);
    }

    #[test]
    fn bool_format() {
        let mut st = state();
        st.set("var.l", Value::Bool(false));
        assert_eq!(
            render_template("v={r.nr:bool}&w={var.l:bool}", &st),
            "v=true&w=false"
        );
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
    fn formulas_in_conditions_and_templates() {
        let s = state();
        assert!(eval_condition("= {r.swr} > 2 and {r.nr}", &s));
        assert!(!eval_condition("= {r.swr} > 3", &s));
        assert_eq!(
            render_template(
                "{= {r.freq} / 1000 :1} kHz, SWR {= round({r.swr}) :int}",
                &s
            ),
            "7074.0 kHz, SWR 3"
        );
        assert_eq!(render_template("{= {r.missing} + 1}", &s), "--");
        assert_eq!(render_template("{= \"a:b\" + 1}", &s), "a:b1");
        assert_eq!(
            template_keys("{r.freq:freq} {= {r.swr} * 2 :1}"),
            vec!["r.freq", "r.swr"]
        );
        assert_eq!(condition_keys("= {a.b} > {c.d}"), vec!["a.b", "c.d"]);
        assert_eq!(condition_keys("!a.b"), vec!["a.b"]);
        assert!(check_template("{= 1 +}").is_err());
        assert!(check_template("{a.b} {= 1 + 2 :int}").is_ok());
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

    #[test]
    fn selector_variables() {
        let mut s = state();
        s.set("var.radio", Value::Text("ftx1".into()));
        assert_eq!(
            resolve_vars("radio.$radio.rx1.mode", &s),
            "radio.ftx1.rx1.mode"
        );
        assert_eq!(
            resolve_vars("{radio.$radio.tx.ptt} $rx", &s),
            "{radio.ftx1.tx.ptt} $rx"
        );
        assert_eq!(resolve_vars("plain.key", &s), "plain.key");
        assert_eq!(
            selector_vars("radio.$radio.$rx.mode $radio"),
            vec!["radio", "rx"]
        );
    }
}
