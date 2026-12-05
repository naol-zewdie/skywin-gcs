//! Text the core writes for operators, kept translatable (NF-07).
//!
//! The core writes English. Alongside the English it sends the template and its values, so a
//! station can show the same sentence in its own language: `Text::new("{name}: battery low
//! {pct}")` with `name` and `pct` filled. A value is itself a [`Text`], so a sentence can be
//! built from translatable parts; a plain value (a name, a figure with its unit, a PX4 message)
//! is a literal, which stations show as it is.
//!
//! Every `Text::new("…")` literal in the core's sources is exported to
//! `clients/shared/src/schema/CoreTexts.ts` by `cargo test -p skywin-proto`, and the station's
//! catalogue test requires a translation for each.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Text {
    /// English template with `{name}` placeholders, or a literal value.
    pub tpl: String,
    #[serde(default)]
    pub vars: BTreeMap<String, Text>,
}

impl Text {
    /// A translatable template. Use a string literal, so the export finds it.
    pub fn new(tpl: &str) -> Self {
        Self { tpl: tpl.into(), vars: BTreeMap::new() }
    }

    /// A value shown as it is (names, figures, PX4's own words).
    pub fn lit(s: impl Into<String>) -> Self {
        Self { tpl: s.into(), vars: BTreeMap::new() }
    }

    /// Fill a placeholder.
    pub fn var(mut self, key: &str, value: impl Into<Text>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }

    /// The English text.
    pub fn render(&self) -> String {
        if self.vars.is_empty() {
            return self.tpl.clone();
        }
        let mut out = String::with_capacity(self.tpl.len() + 16);
        let mut rest = self.tpl.as_str();
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            match after.find('}') {
                Some(close) if self.vars.contains_key(&after[..close]) => {
                    out.push_str(&self.vars[&after[..close]].render());
                    rest = &after[close + 1..];
                }
                _ => {
                    out.push('{');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// Join parts with ", " (each stays translatable).
    pub fn join(parts: Vec<Text>) -> Text {
        let mut it = parts.into_iter();
        let Some(first) = it.next() else { return Text::lit("") };
        it.fold(first, |acc, p| Text::new("{a}, {b}").var("a", acc).var("b", p))
    }
}

impl From<String> for Text {
    fn from(s: String) -> Self {
        Text::lit(s)
    }
}

impl From<&String> for Text {
    fn from(s: &String) -> Self {
        Text::lit(s.as_str())
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Text::lit(s)
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.render())
    }
}

/// Every `Text::new("…")` literal in the given sources, in order of first use.
pub fn templates_in(source: &str, out: &mut Vec<String>) {
    const MARK: &str = "Text::new(\"";
    let mut rest = source;
    while let Some(i) = rest.find(MARK) {
        rest = &rest[i + MARK.len()..];
        let mut s = String::new();
        let mut chars = rest.char_indices();
        let mut end = rest.len();
        while let Some((j, c)) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some((_, 'n')) => s.push('\n'),
                    Some((_, c2)) => s.push(c2),
                    None => break,
                },
                '"' => {
                    end = j + 1;
                    break;
                }
                _ => s.push(c),
            }
        }
        rest = &rest[end..];
        if !out.contains(&s) {
            out.push(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_nested_parts() {
        let t = Text::new("{name}: {what}.").var("name", "SW-01").var("what", Text::new("hold at {alt}").var("alt", "30 m"));
        assert_eq!(t.render(), "SW-01: hold at 30 m.");
        // Unknown or unfilled braces stay as written.
        assert_eq!(Text::new("{x} and {y}").var("x", "a").render(), "a and {y}");
        assert_eq!(Text::join(vec!["a".into(), "b".into(), "c".into()]).render(), "a, b, c");
    }

    #[test]
    fn finds_templates_in_sources() {
        let mut v = Vec::new();
        templates_in(r#"x(Text::new("A {n}")); y(Text::new("Say \"hi\"")); Text::new("A {n}")"#, &mut v);
        assert_eq!(v, ["A {n}", "Say \"hi\""]);
    }
}
