//! Attribute projection (clause 4.21): the `pick` and `omit` parameters of retrieval and query
//! (6.4.3.2, 6.5.3.1), the members of an NGSI-LD Query (5.2.23), and `notification.pick` and
//! `notification.omit` of a subscription (5.2.14). Each names Entity members: `id`, `type`,
//! `scope`, or attributes. A Linked Entity term (`locatedAt{id,name}`) projects the entities that
//! Relationship links to, when Linked Entity retrieval (`join`) is used; without `join` it is
//! BadRequestData (5.7.1.4). In `pick` the Relationship itself is kept; in `omit` only the named
//! members of the linked entities are removed.

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::validate_name;
use std::collections::HashMap;

/// The Entity members that are not attributes and can be projected.
pub const CORE_MEMBERS: [&str; 3] = ["id", "type", "scope"];

/// A parsed projection: core members by name, attributes by expanded IRI, and the projections
/// of linked entities by the Relationship (expanded IRI) that links them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projection {
    pub members: Vec<String>,
    pub attrs: Vec<String>,
    pub linked: HashMap<String, Projection>,
}

impl Projection {
    pub fn names_member(&self, member: &str) -> bool {
        self.members.iter().any(|m| m == member)
    }

    pub fn names_attr(&self, iri: &str) -> bool {
        self.attrs.iter().any(|a| a == iri)
    }
}

/// One term of the projection grammar: a name and, for a Relationship, the projection of the
/// linked entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub name: String,
    pub nested: Option<Vec<Term>>,
}

fn bad(text: &str, why: &str) -> NgsiError {
    NgsiError::bad_data(format!("invalid attribute projection {text:?}: {why} (clause 4.21)"))
}

struct Parser<'a> {
    text: &'a str,
    chars: Vec<char>,
    pos: usize,
}

impl Parser<'_> {
    fn terms(&mut self) -> NgsiResult<Vec<Term>> {
        let mut terms = Vec::new();
        loop {
            let start = self.pos;
            while self.pos < self.chars.len() && !",|{}".contains(self.chars[self.pos]) {
                if self.chars[self.pos].is_whitespace() {
                    return Err(bad(self.text, "white space"));
                }
                self.pos += 1;
            }
            let name: String = self.chars[start..self.pos].iter().collect();
            if name.is_empty() {
                return Err(bad(self.text, "an empty name"));
            }
            validate_name(&name).map_err(|_| bad(self.text, &format!("{name:?} is not an attribute name")))?;
            let nested = if self.chars.get(self.pos) == Some(&'{') {
                self.pos += 1;
                let inner = self.terms()?;
                if self.chars.get(self.pos) != Some(&'}') {
                    return Err(bad(self.text, "an unclosed Linked Entity term"));
                }
                self.pos += 1;
                Some(inner)
            } else {
                None
            };
            terms.push(Term { name, nested });
            match self.chars.get(self.pos) {
                Some(',' | '|') => self.pos += 1,
                None | Some('}') => return Ok(terms),
                Some(_) => return Err(bad(self.text, "a name directly after a Linked Entity term")),
            }
        }
    }
}

/// Parses a projection (clause 4.21): names separated by `,` or `|`, each optionally followed by
/// one `{...}` Linked Entity term, which may nest.
pub fn parse(text: &str) -> NgsiResult<Vec<Term>> {
    let mut parser = Parser { text, chars: text.chars().collect(), pos: 0 };
    let terms = parser.terms()?;
    if parser.pos != parser.chars.len() {
        return Err(bad(text, "an unbalanced Linked Entity term"));
    }
    Ok(terms)
}

fn has_nested(terms: &[Term]) -> bool {
    terms.iter().any(|t| t.nested.is_some())
}

async fn build(ld: &Ld, ctx: &LdContext, terms: &[Term], omit: bool, out: &mut Projection) -> NgsiResult<()> {
    for term in terms {
        if CORE_MEMBERS.contains(&term.name.as_str()) {
            if term.nested.is_some() {
                return Err(NgsiError::bad_data(format!("{} cannot have a Linked Entity term", term.name)));
            }
            out.members.push(term.name.clone());
            continue;
        }
        let iri = ld.expand_term(&term.name, ctx).await?;
        match &term.nested {
            Some(inner) => {
                let mut linked = out.linked.remove(&iri).unwrap_or_default();
                Box::pin(build(ld, ctx, inner, omit, &mut linked)).await?;
                out.linked.insert(iri.clone(), linked);
                // pick keeps the Relationship; omit removes only members of the linked entities.
                if !omit {
                    out.attrs.push(iri);
                }
            }
            None => out.attrs.push(iri),
        }
    }
    Ok(())
}

/// Parses and expands a projection given as one string (a URL parameter) or as several
/// strings (a JSON array member); `join` tells whether Linked Entity retrieval was asked for.
pub async fn compile(ld: &Ld, ctx: &LdContext, items: &[String], join: bool, omit: bool) -> NgsiResult<Projection> {
    if items.is_empty() {
        return Err(NgsiError::bad_data("an attribute projection cannot be empty (clause 4.21)"));
    }
    let mut out = Projection::default();
    for item in items {
        let terms = parse(item)?;
        if has_nested(&terms) && !join {
            return Err(NgsiError::bad_data(format!(
                "{item:?} projects attributes of Linked Entities, which needs join (clause 5.7.1.4)"
            )));
        }
        build(ld, ctx, &terms, omit, &mut out).await?;
    }
    Ok(out)
}

/// The rules for combining projections. V1.9.1 does not state them; `attrs` (and
/// `notification.attributes`) is a deprecated synonym of `pick`, so giving it with `pick` or
/// `omit` is ambiguous, and a member both picked and omitted is contradictory. All three are
/// refused as BadRequestData, as for subscriptions (subs::validate_members).
pub fn check_combination(attrs: bool, pick: Option<&Projection>, omit: Option<&Projection>) -> NgsiResult<()> {
    if attrs && (pick.is_some() || omit.is_some()) {
        return Err(NgsiError::bad_data("attrs is a synonym of pick and cannot be combined with pick or omit"));
    }
    if let (Some(pick), Some(omit)) = (pick, omit) {
        let both = pick
            .members
            .iter()
            .find(|m| omit.names_member(m))
            .or_else(|| pick.attrs.iter().find(|a| omit.names_attr(a)));
        if let Some(both) = both {
            return Err(NgsiError::bad_data(format!("{both} is both picked and omitted")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        parse(text).unwrap().into_iter().map(|t| t.name).collect()
    }

    #[test]
    fn the_grammar_of_clause_4_21() {
        assert_eq!(names("id,name"), ["id", "name"]);
        assert_eq!(names("name|category"), ["name", "category"]);
        assert_eq!(names("id,locatedAt{name},category"), ["id", "locatedAt", "category"]);
        assert_eq!(names("https://example.org/name"), ["https://example.org/name"]);
        let nested = parse("a{b{c},d}").unwrap();
        assert_eq!(nested[0].nested.as_ref().unwrap()[0].nested.as_ref().unwrap()[0].name, "c");
        for invalid in [
            "id;name",
            "id,locatedAt{name",
            "id,locatedAt{{name}",
            "id,,name",
            "#name",
            "",
            "a{}",
            "a{b}c",
            "{a}",
            "a b",
            "name}",
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn combinations() {
        let p = |m: &[&str], a: &[&str]| Projection {
            members: m.iter().map(|s| s.to_string()).collect(),
            attrs: a.iter().map(|s| s.to_string()).collect(),
            linked: HashMap::new(),
        };
        assert!(check_combination(true, Some(&p(&[], &["n"])), None).is_err());
        assert!(check_combination(true, None, Some(&p(&[], &["n"]))).is_err());
        assert!(check_combination(false, Some(&p(&[], &["n"])), Some(&p(&[], &["n"]))).is_err());
        assert!(check_combination(false, Some(&p(&["id"], &[])), Some(&p(&["id"], &[]))).is_err());
        assert!(check_combination(false, Some(&p(&["id"], &["n"])), Some(&p(&["type"], &["c"]))).is_ok());
    }
}
