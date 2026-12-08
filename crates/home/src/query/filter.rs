//! The filter tree: conditions on one field each, joined by `and`, `or`
//! and `not`, and what each condition matches.

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::subject::{Scope, Subject, Val, known_field, relative_day, value};

/// A filter: a condition, or conditions joined.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Filter {
    And(All),
    Or(Any),
    Not(Not),
    Cond(Cond),
}

/// Every filter matches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct All {
    pub and: Vec<Filter>,
}

/// At least one filter matches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Any {
    pub or: Vec<Filter>,
}

/// The filter does not match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Not {
    pub not: Box<Filter>,
}

/// One condition on one field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cond {
    /// A task field (`status`, `labels`, `dueDate`, ...) or one a query
    /// works out: `id`, `project`, `statusType`, `blocked`, `blocking`,
    /// `hasSubIssues`, `ancestors` (everything above through `parent` and
    /// `milestone`), `content` (title, body and comments) or `manual`.
    pub field: String,
    pub op: Op,
    /// What to compare with. `me` names the caller. Dates may be relative:
    /// `today`, `-7d`, `+2w`, `1m`.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub value: Value,
}

/// How a condition compares. On a list field (`labels`), `is` means the
/// list holds the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    Is,
    IsNot,
    /// `value` is a list; any of it.
    AnyOf,
    /// `value` is a list; none of it.
    NoneOf,
    /// `value` is a list; all of it (labels).
    AllOf,
    /// Null, blank, `none` or an empty list.
    Empty,
    NotEmpty,
    /// Every word of `value` appears, ignoring case.
    Contains,
    NotContains,
    Lt,
    Lte,
    Gt,
    Gte,
    /// `value` is `[from, to]`, both included.
    Between,
}

impl Filter {
    pub fn cond(field: &str, op: Op, value: Value) -> Filter {
        Filter::Cond(Cond {
            field: field.to_owned(),
            op,
            value,
        })
    }

    pub fn all(filters: Vec<Filter>) -> Filter {
        Filter::And(All { and: filters })
    }

    #[must_use]
    pub fn negate(self) -> Filter {
        Filter::Not(Not {
            not: Box::new(self),
        })
    }

    /// Refuse a filter that names an unknown field or gives an op the wrong
    /// kind of value, so it never silently matches nothing.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Filter::And(All { and: fs }) | Filter::Or(Any { or: fs }) => {
                fs.iter().try_for_each(Filter::check)
            }
            Filter::Not(Not { not }) => not.check(),
            Filter::Cond(c) => c.check(),
        }
    }

    /// Whether `s`, on `scope`'s board, matches.
    pub fn test(&self, s: &impl Subject, scope: &Scope<'_>) -> bool {
        match self {
            Filter::And(All { and }) => and.iter().all(|f| f.test(s, scope)),
            Filter::Or(Any { or }) => or.iter().any(|f| f.test(s, scope)),
            Filter::Not(Not { not }) => !not.test(s, scope),
            Filter::Cond(c) => c.test(s, scope),
        }
    }
}

impl Cond {
    fn check(&self) -> Result<(), String> {
        let field = &self.field;
        if !known_field(field) {
            return Err(format!("no field `{field}` to filter on"));
        }
        let ok = match self.op {
            Op::Empty | Op::NotEmpty => true,
            Op::AnyOf | Op::NoneOf | Op::AllOf => self.value.is_array(),
            Op::Between => self.value.as_array().is_some_and(|a| a.len() == 2),
            Op::Contains | Op::NotContains => self.value.is_string(),
            Op::Is | Op::IsNot | Op::Lt | Op::Lte | Op::Gt | Op::Gte => !self.value.is_null(),
        };
        if ok {
            return Ok(());
        }
        let wants = match self.op {
            Op::AnyOf | Op::NoneOf | Op::AllOf => "a list",
            Op::Between => "a list of two: [from, to]",
            Op::Contains | Op::NotContains => "words",
            _ => "a value",
        };
        Err(format!("`{field}` {:?} needs {wants}", self.op))
    }

    fn test(&self, s: &impl Subject, scope: &Scope<'_>) -> bool {
        let have = value(s, &self.field);
        let is = |want: &Value| self.is(&have, want, scope);
        let list = || self.value.as_array().map(Vec::as_slice).unwrap_or_default();
        let order = |want: &Value| order(&have, want, scope.today);
        match self.op {
            Op::Is => is(&self.value),
            Op::IsNot => !is(&self.value),
            Op::AnyOf => list().iter().any(is),
            Op::NoneOf => !list().iter().any(is),
            Op::AllOf => list().iter().all(is),
            Op::Empty => have.is_empty(),
            Op::NotEmpty => !have.is_empty(),
            Op::Contains => contains(&have, &self.value),
            Op::NotContains => !contains(&have, &self.value),
            Op::Lt => order(&self.value) == Some(Ordering::Less),
            Op::Lte => matches!(order(&self.value), Some(Ordering::Less | Ordering::Equal)),
            Op::Gt => order(&self.value) == Some(Ordering::Greater),
            Op::Gte => matches!(
                order(&self.value),
                Some(Ordering::Greater | Ordering::Equal)
            ),
            Op::Between => {
                let [from, to] = list() else { return false };
                matches!(order(from), Some(Ordering::Greater | Ordering::Equal))
                    && matches!(order(to), Some(Ordering::Less | Ordering::Equal))
            }
        }
    }

    /// Whether `have` is `want`: `me` is the caller, a status word is the
    /// project's own status, and text ignores case.
    fn is(&self, have: &Val, want: &Value, scope: &Scope<'_>) -> bool {
        let want_text = want.as_str().map(|w| match (w, self.field.as_str()) {
            ("me", _) => scope.me.to_owned(),
            (w, "status") => scope.model.resolve(w),
            (w, _) => w.to_owned(),
        });
        let same = |t: &str| {
            want_text
                .as_deref()
                .is_some_and(|w| t.eq_ignore_ascii_case(w))
        };
        match have {
            Val::Null => want.is_null(),
            Val::Text(t) => same(t),
            Val::Texts(ts) => ts.iter().any(|t| same(t)),
            Val::Num(n) => number(want) == Some(*n),
            Val::Bool(b) => want.as_bool().or_else(|| want_text?.parse().ok()) == Some(*b),
        }
    }
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn contains(have: &Val, words: &Value) -> bool {
    let text = have.display().to_lowercase();
    words
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .all(|w| text.contains(&w.to_lowercase()))
}

/// How `have` stands against `want`: numbers as numbers, dates by day
/// (`want` may be relative). An empty field stands nowhere.
fn order(have: &Val, want: &Value, today: i64) -> Option<Ordering> {
    match have {
        Val::Num(n) => n.partial_cmp(&number(want)?),
        Val::Text(t) => {
            let day = super::subject::day_of(t)?;
            let want = relative_day(want.as_str()?, today)?;
            Some(day.cmp(&want))
        }
        _ => None,
    }
}
