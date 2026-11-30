//! Check expressions for automatic steps, e.g. `battery_pct >= 95 and cell_spread_v < 0.05`.
//!
//! Grammar: `cond ("and" cond)*`, where `cond` is `name op literal` and `op` is one of
//! `>= <= > < == !=`. Literals are numbers, `true`, `false` or "quoted strings".
//! A variable that is missing or stale makes the result Unknown, never Pass.

use skywin_proto::api::CheckStatus;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Num(f64),
    Bool(bool),
    Str(String),
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Num(n) if n.fract() == 0.0 && n.abs() < 1e9 => write!(f, "{n:.0}"),
            Value::Num(n) => write!(f, "{n:.2}"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Str(s) => write!(f, "{s}"),
        }
    }
}

pub type Vars = HashMap<String, Value>;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Ge,
    Le,
    Gt,
    Lt,
    Eq,
    Ne,
}

impl Op {
    fn symbol(self) -> &'static str {
        match self {
            Op::Ge => "≥",
            Op::Le => "≤",
            Op::Gt => ">",
            Op::Lt => "<",
            Op::Eq => "=",
            Op::Ne => "≠",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Cond {
    var: String,
    op: Op,
    lit: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    conds: Vec<Cond>,
}

fn parse_cond(s: &str) -> Result<Cond, String> {
    let ops = [(">=", Op::Ge), ("<=", Op::Le), ("==", Op::Eq), ("!=", Op::Ne), (">", Op::Gt), ("<", Op::Lt)];
    let (pos, sym, op) = ops
        .iter()
        .filter_map(|(sym, op)| s.find(sym).map(|p| (p, *sym, *op)))
        .min_by_key(|(p, sym, _)| (*p, std::cmp::Reverse(sym.len())))
        .ok_or_else(|| format!("no comparison in '{s}'"))?;
    let var = s[..pos].trim();
    let lit = s[pos + sym.len()..].trim();
    if var.is_empty() || !var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
        return Err(format!("bad variable name '{var}'"));
    }
    let lit = if lit == "true" || lit == "false" {
        Value::Bool(lit == "true")
    } else if let Some(q) = lit.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
        Value::Str(q.to_string())
    } else {
        Value::Num(lit.parse::<f64>().map_err(|_| format!("bad value '{lit}' in '{s}'"))?)
    };
    if !matches!(lit, Value::Num(_)) && !matches!(op, Op::Eq | Op::Ne) {
        return Err(format!("only == and != work with text or true/false ('{s}')"));
    }
    Ok(Cond { var: var.to_string(), op, lit })
}

pub fn parse(s: &str) -> Result<Expr, String> {
    let conds = s.split(" and ").map(parse_cond).collect::<Result<Vec<_>, _>>()?;
    if conds.is_empty() {
        return Err("empty check".into());
    }
    Ok(Expr { conds })
}

impl Expr {
    /// Result and a plain-language detail, e.g. "battery_pct 87 (needs ≥ 95)".
    pub fn eval(&self, vars: &Vars) -> (CheckStatus, String) {
        let mut status = CheckStatus::Pass;
        let mut parts = Vec::new();
        for c in &self.conds {
            let want = format!("{} {}", c.op.symbol(), c.lit);
            match vars.get(&c.var) {
                None => {
                    if status == CheckStatus::Pass {
                        status = CheckStatus::Unknown;
                    }
                    parts.push(format!("{} unknown (needs {want})", c.var));
                }
                Some(v) => {
                    let ok = match (v, &c.lit) {
                        (Value::Num(a), Value::Num(b)) => match c.op {
                            Op::Ge => a >= b,
                            Op::Le => a <= b,
                            Op::Gt => a > b,
                            Op::Lt => a < b,
                            Op::Eq => (a - b).abs() < 1e-9,
                            Op::Ne => (a - b).abs() >= 1e-9,
                        },
                        (a, b) => match c.op {
                            Op::Eq => a == b,
                            Op::Ne => a != b,
                            _ => false,
                        },
                    };
                    if !ok {
                        status = CheckStatus::Fail;
                        parts.push(format!("{} {v} (needs {want})", c.var));
                    } else {
                        parts.push(format!("{} {v}", c.var));
                    }
                }
            }
        }
        (status, parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, Value)]) -> Vars {
        v.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn numbers_bools_and_strings() {
        let e = parse("battery_pct >= 95 and cell_spread_v < 0.05").unwrap();
        let (s, d) = e.eval(&vars(&[("battery_pct", Value::Num(97.0)), ("cell_spread_v", Value::Num(0.02))]));
        assert_eq!(s, CheckStatus::Pass, "{d}");
        let (s, d) = e.eval(&vars(&[("battery_pct", Value::Num(87.0)), ("cell_spread_v", Value::Num(0.02))]));
        assert_eq!(s, CheckStatus::Fail);
        assert!(d.contains("battery_pct 87 (needs ≥ 95)"), "{d}");

        let e = parse(r#"link.primary.state == "up" and connected == true"#).unwrap();
        let ok = vars(&[("link.primary.state", Value::Str("up".into())), ("connected", Value::Bool(true))]);
        assert_eq!(e.eval(&ok).0, CheckStatus::Pass);
    }

    #[test]
    fn missing_is_unknown_and_fail_wins() {
        let e = parse("battery_pct >= 95 and satellites >= 8").unwrap();
        assert_eq!(e.eval(&vars(&[("battery_pct", Value::Num(99.0))])).0, CheckStatus::Unknown);
        assert_eq!(e.eval(&vars(&[("battery_pct", Value::Num(50.0))])).0, CheckStatus::Fail);
        assert_eq!(e.eval(&Vars::new()).0, CheckStatus::Unknown);
    }

    #[test]
    fn type_mismatch_fails_rather_than_passes() {
        let e = parse("armed == false").unwrap();
        assert_eq!(e.eval(&vars(&[("armed", Value::Num(0.0))])).0, CheckStatus::Fail);
    }

    #[test]
    fn bad_expressions_are_rejected() {
        for bad in ["battery_pct", "battery_pct >= abc", "armed > true", "bad name >= 3", ""] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        // `>=` is not read as `>` followed by `=3`.
        assert!(parse("a >= 3").is_ok());
    }
}
