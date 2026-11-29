//! Reading only the members of a stored entity that a filter needs. A filter usually reads one
//! attribute and rejects the entity, so building the rest of it is work thrown away.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;
use std::fmt;

pub(super) fn unreadable(e: impl fmt::Display) -> NgsiError {
    NgsiError::internal(format!("stored entity is unreadable: {e}"))
}

/// The members of the entity in `text` named in `wanted`; the others are skipped unparsed.
pub(super) fn members(text: &[u8], wanted: &[&str]) -> NgsiResult<Expanded> {
    let mut de = serde_json::Deserializer::from_slice(text);
    let found = de.deserialize_map(Members(wanted)).map_err(unreadable)?;
    de.end().map_err(unreadable)?;
    Ok(found)
}

struct Members<'a>(&'a [&'a str]);

impl<'de> Visitor<'de> for Members<'_> {
    type Value = Expanded;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an expanded entity")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Expanded, A::Error> {
        let mut out = Expanded::new();
        while let Some(name) = map.next_key_seed(Name(self.0))? {
            match name {
                Some(name) => {
                    out.insert(name.to_string(), map.next_value::<Value>()?);
                }
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(out)
    }
}

/// A member name, as the wanted name it equals; nothing is allocated for the others.
struct Name<'a>(&'a [&'a str]);

impl<'de, 'a> serde::de::DeserializeSeed<'de> for Name<'a> {
    type Value = Option<&'a str>;

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<Self::Value, D::Error> {
        de.deserialize_str(self)
    }
}

impl<'de, 'a> Visitor<'de> for Name<'a> {
    type Value = Option<&'a str>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a member name")
    }

    fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Self::Value, E> {
        Ok(self.0.iter().find(|w| **w == name).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_wanted_members_are_read() {
        let e = json!({"@id": "urn:a", "ex:a": [{"x": [1, {"y": "\"}"}]}], "ex:\u{e9}\"": true, "ex:b": null});
        let text = serde_json::to_vec(&e).unwrap();
        assert_eq!(Value::Object(members(&text, &["ex:a"]).unwrap()), json!({"ex:a": e["ex:a"]}));
        assert_eq!(Value::Object(members(&text, &["ex:\u{e9}\"", "none"]).unwrap()), json!({"ex:\u{e9}\"": true}));
        assert_eq!(members(&text, &[]).unwrap(), Expanded::new());
        assert!(members(b"{\"a\":1", &["a"]).is_err());
        assert!(members(b"[]", &["a"]).is_err());
    }
}
