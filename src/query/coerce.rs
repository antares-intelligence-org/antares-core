//! `expandValues` (ETSI GS CIM 009 V1.9.1 clauses 4.9, 5.5.7, 5.7.2.4; Tables 5.2.12-1, 5.2.23-1,
//! 6.4.3.2-1, 6.18.3.2-1): the attributes whose values are expanded against the request's
//! @context, with JSON-LD type coercion, before the query is executed.
//!
//! Entities are stored expanded, so a VocabProperty's `vocab` and a Relationship's `object` are
//! held as IRIs: the core @context coerces `vocab` with `@vocab` and `object` with `@id`. A query
//! value written as a term (`"tram"`) cannot equal such an IRI unless it is expanded the same way.
//! For a Query Term whose attribute is listed, each string or URI the term compares with is
//! therefore coerced as the member it is compared with is coerced: like `vocab` (a term, a compact
//! IRI, or relative to `@vocab`) against a VocabProperty value, like `object` (a compact IRI or an
//! absolute IRI) against a Relationship object, and not at all against a literal, such as a
//! Property's string value, which the core @context does not coerce (clause 5.5.7 names
//! VocabProperty values among the expanded short-hand strings, not Property values). Numbers,
//! booleans, dates and times are not strings and are compared as they are; patterns (`~=`) are
//! regular expressions, not values, and are not expanded. Attributes that are not listed keep the
//! literal comparison.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity;
use ngsi_ld::query::q::{ComparableValue, Comparison, EqualityValue, Query, Value as QValue};
use serde_json::Value;
use std::collections::HashMap;

/// How the stored member a target value comes from was coerced by the core @context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coercion {
    /// A literal (`@value`): no coercion.
    Literal,
    /// `@type: @vocab`, as `vocab` (VocabProperty).
    Vocab,
    /// `@type: @id`, as `object` (Relationship), or another node reference.
    Id,
}

/// A query value expanded both ways it can be coerced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coerced {
    pub vocab: String,
    pub id: String,
}

/// Query values (as written) and their expansions, for the terms on listed attributes.
pub type Expansions = HashMap<String, Coerced>;

/// The value to compare a target with, given how the target's member was coerced.
pub fn effective<'a>(expansions: Option<&'a Expansions>, coercion: Coercion, literal: &'a str) -> &'a str {
    match (expansions.and_then(|e| e.get(literal)), coercion) {
        (Some(c), Coercion::Vocab) => &c.vocab,
        (Some(c), Coercion::Id) => &c.id,
        _ => literal,
    }
}

/// Reads a comma-separated list of attribute names (the GET parameter, or the String member of
/// a Subscription or Query). Every item must be an attribute name (clause 4.6.2).
pub fn parse_list(text: &str, what: &str) -> NgsiResult<Vec<String>> {
    let items: Vec<String> = text.split(',').map(|s| s.trim().to_string()).collect();
    if items.iter().any(String::is_empty) {
        return Err(NgsiError::bad_data(format!("{what} must be a comma separated list of attribute names")));
    }
    for item in &items {
        entity::validate_name(item).map_err(|e| NgsiError::bad_data(format!("{what}: {}", e.detail)))?;
    }
    Ok(items)
}

/// `expandValues` as a Subscription or Query member: a String (Tables 5.2.12-1, 5.2.23-1).
pub fn from_member(value: Option<&Value>) -> NgsiResult<Vec<String>> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::String(text)) => parse_list(text, "expandValues"),
        Some(_) => Err(NgsiError::bad_data("expandValues must be a string of comma separated attribute names")),
    }
}

/// The strings a query compares with in the terms `listed` selects.
pub fn literals(query: &Query, listed: &dyn Fn(&ngsi_ld::query::q::QueryTerm) -> bool, out: &mut Vec<String>) {
    match query {
        Query::Term(term) => {
            if listed(term)
                && let Some(comparison) = &term.comparison
            {
                comparison_literals(comparison, out);
            }
        }
        Query::And(ops) | Query::Or(ops) => ops.as_slice().iter().for_each(|q| literals(q, listed, out)),
    }
}

fn comparison_literals(comparison: &Comparison, out: &mut Vec<String>) {
    let mut text = |c: &ComparableValue| {
        if let ComparableValue::Text(t) = c {
            out.push(t.clone());
        }
    };
    match comparison {
        Comparison::Equal(eq) | Comparison::Unequal(eq) => match eq {
            EqualityValue::Single(QValue::Comparable(c)) => text(c),
            EqualityValue::Single(QValue::Boolean(_)) => {}
            EqualityValue::List(list) => list.as_slice().iter().for_each(|v| {
                if let QValue::Comparable(c) = v {
                    text(c)
                }
            }),
            EqualityValue::Range(range) => {
                text(range.min());
                text(range.max());
            }
            EqualityValue::Uri(uri) => out.push(uri.to_string()),
        },
        Comparison::Greater(c) | Comparison::GreaterOrEqual(c) | Comparison::Less(c) | Comparison::LessOrEqual(c) => {
            text(c)
        }
        Comparison::Matches(_) | Comparison::NotMatches(_) => {}
    }
}

#[cfg(test)]
#[path = "coerce_tests.rs"]
mod tests;
