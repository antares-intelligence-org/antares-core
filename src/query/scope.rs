//! NGSI-LD Scopes (clause 4.18) and the Scope Query Language (`scopeQ`, clause 4.19).
//! A scopeQ is a disjunction (`,` or `|`) of scopes, each either `/a/b` (exactly that scope, `+`
//! matching any one level), `/a/b/#` (that scope and every scope below it), or a parenthesized
//! conjunction `(/a;/b)`; `/#` alone matches any entity that has a scope.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use serde_json::Value;

use crate::model::vocab::SCOPE;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern {
    levels: Vec<String>,
    below: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeQuery {
    /// Disjunction of conjunctions; empty means `/#` (any scope).
    any_of: Vec<Vec<Pattern>>,
}

fn is_level(level: &str) -> bool {
    let mut chars = level.chars();
    chars.next().is_some_and(char::is_alphabetic) && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// Clause 4.18: `[/]Level(/Level)*`, a level being a letter followed by letters, digits or `_`.
pub fn validate_scope(scope: &str) -> NgsiResult<()> {
    let levels = scope.strip_prefix('/').unwrap_or(scope);
    if scope == crate::model::vocab::NGSI_NULL || (!levels.is_empty() && levels.split('/').all(is_level)) {
        Ok(())
    } else {
        Err(NgsiError::bad_data(format!("{scope:?} is not a valid scope (clause 4.18)")))
    }
}

fn levels(scope: &str) -> Vec<&str> {
    scope.strip_prefix('/').unwrap_or(scope).split('/').collect()
}

impl Pattern {
    fn parse(text: &str, whole: &str) -> NgsiResult<Self> {
        let bad = || NgsiError::bad_data(format!("invalid scopeQ {whole:?} (clause 4.19)"));
        let rest = text.strip_prefix('/').ok_or_else(bad)?;
        let (rest, below) = match rest.strip_suffix("/#") {
            Some(r) => (r, true),
            None => (rest, false),
        };
        let levels: Vec<String> = rest.split('/').map(str::to_string).collect();
        if levels.iter().any(|l| l != "+" && !is_level(l)) {
            return Err(bad());
        }
        Ok(Self { levels, below })
    }

    fn matches(&self, scope: &str) -> bool {
        let actual = levels(scope);
        let fits = if self.below { actual.len() >= self.levels.len() } else { actual.len() == self.levels.len() };
        fits && self.levels.iter().zip(&actual).all(|(p, a)| p == "+" || p == a)
    }
}

impl ScopeQuery {
    pub fn parse(text: &str) -> NgsiResult<Self> {
        if text == "/#" {
            return Ok(Self { any_of: Vec::new() });
        }
        let bad = || NgsiError::bad_data(format!("invalid scopeQ {text:?} (clause 4.19)"));
        let mut any_of = Vec::new();
        let mut depth = 0;
        let mut start = 0;
        let mut items = Vec::new();
        for (i, c) in text.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth = if depth == 0 { return Err(bad()) } else { depth - 1 },
                ',' | '|' if depth == 0 => {
                    items.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        if depth != 0 {
            return Err(bad());
        }
        items.push(&text[start..]);
        for item in items {
            let conjunction = match item.strip_prefix('(').and_then(|i| i.strip_suffix(')')) {
                Some(inner) => inner.split(';').map(|p| Pattern::parse(p, text)).collect::<NgsiResult<Vec<_>>>()?,
                None => vec![Pattern::parse(item, text)?],
            };
            any_of.push(conjunction);
        }
        Ok(Self { any_of })
    }

    pub fn matches(&self, entity: &Expanded) -> bool {
        self.matches_scopes(&scopes_of(entity))
    }

    /// Whether a set of scopes, held together at one time, satisfies the query.
    pub fn matches_scopes(&self, scopes: &[String]) -> bool {
        if self.any_of.is_empty() {
            return !scopes.is_empty();
        }
        self.any_of.iter().any(|all| all.iter().all(|p| scopes.iter().any(|s| p.matches(s))))
    }
}

/// The scopes of an expanded entity.
pub fn scopes_of(entity: &Expanded) -> Vec<String> {
    entity
        .get(SCOPE)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.get("@value").and_then(Value::as_str).or_else(|| i.as_str()))
                .filter(|s| *s != crate::model::vocab::NGSI_NULL)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entity(scopes: &[&str]) -> Expanded {
        let values: Vec<Value> = scopes.iter().map(|s| json!({"@value": s})).collect();
        json!({"@id": "urn:x", SCOPE: values}).as_object().unwrap().clone()
    }

    fn check(q: &str, scopes: &[&str]) -> bool {
        ScopeQuery::parse(q).unwrap().matches(&entity(scopes))
    }

    #[test]
    fn the_examples_of_clause_4_19() {
        assert!(check("/Madrid", &["/Madrid"]));
        assert!(!check("/Madrid", &["/Madrid/Gardens"]));
        assert!(check("/Madrid/Gardens/#", &["/Madrid/Gardens/ParqueNorte/Parterre1"]));
        assert!(check("/Madrid/Gardens/#", &["/Madrid/Gardens"]));
        assert!(!check("/Madrid/Gardens/#", &["/Madrid/Sights"]));
        assert!(check("/Madrid/+/ParqueNorte", &["/Madrid/Sights/ParqueNorte"]));
        assert!(check("(/Madrid/Districts;/CompanyA)", &["/Madrid/Districts", "/CompanyA"]));
        assert!(!check("(/Madrid/Districts;/CompanyA)", &["/Madrid/Districts"]));
        assert!(check("(/Madrid/Districts;/CompanyA)|/CompanyB", &["/CompanyB"]));
        assert!(check("(/Madrid/Districts;/CompanyA),/CompanyB", &["/CompanyB"]));
        assert!(check("/#", &["/Any"]));
        assert!(!check("/#", &[]));
        assert!(check("/Madrid", &["Madrid"]), "a scope without the leading slash");
        for bad in ["Madrid", "/", "/Mad rid", "(/a;/b", "/a)", "/1a", "/a//b", ""] {
            assert!(ScopeQuery::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn scope_grammar() {
        for good in ["/Madrid", "Madrid", "/Madrid/Gardens/ParqueNorte", "/München/Zone_1", "urn:ngsi-ld:null"] {
            assert!(validate_scope(good).is_ok(), "{good}");
        }
        for bad in ["", "/", "/1st", "/a b", "/a//b", "/a/"] {
            assert!(validate_scope(bad).is_err(), "{bad}");
        }
    }
}
