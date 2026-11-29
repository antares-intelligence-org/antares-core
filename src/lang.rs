//! The NGSI-LD Language Filter (clause 4.15): `lang` turns each LanguageProperty into a Property
//! whose value is the string for the preferred natural language, with a non-reified `lang` member
//! naming the language returned. Preferences follow RFC 9110 (12.4.2) quality values; a tag
//! matches an entry with the same tag, or a more general one by truncation (RFC 4647 lookup);
//! `*` matches any. When nothing matches, any available language is returned (clause 4.15).

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use crate::model::vocab::{HAS_LANGUAGE_MAP, HAS_VALUE, LANGUAGEPROPERTY, PROPERTY};
use serde_json::{Value, json};

const LANG: &str = "https://uri.etsi.org/ngsi-ld/lang";

/// Language preferences, most preferred first.
#[derive(Debug, Clone, PartialEq)]
pub struct LangFilter {
    preferences: Vec<String>,
}

fn valid_tag(tag: &str) -> bool {
    tag == "*"
        || (!tag.is_empty()
            && tag
                .split('-')
                .all(|part| (1..=8).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric())))
}

impl LangFilter {
    /// Parses `fr-CH,fr;q=0.9,en;q=0.8,*;q=0.5`. A malformed tag or weight is BadRequestData.
    pub fn parse(text: &str) -> NgsiResult<Self> {
        let bad = |why: String| NgsiError::bad_data(format!("invalid lang {text:?}: {why} (clause 4.15)"));
        let mut weighted = Vec::new();
        for (index, item) in text.split(',').enumerate() {
            let mut parts = item.split(';').map(str::trim);
            let tag = parts.next().unwrap_or_default();
            if !valid_tag(tag) {
                return Err(bad(format!("{tag:?} is not a language tag")));
            }
            let mut q = 1.0_f64;
            for param in parts {
                let weight = param.strip_prefix("q=").ok_or_else(|| bad(format!("unknown parameter {param:?}")))?;
                q = weight
                    .parse()
                    .ok()
                    .filter(|w| (0.0..=1.0).contains(w))
                    .ok_or_else(|| bad(format!("weight {weight:?}")))?;
            }
            if q > 0.0 {
                weighted.push((q, index, tag.to_ascii_lowercase()));
            }
        }
        weighted.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        Ok(Self { preferences: weighted.into_iter().map(|(_, _, tag)| tag).collect() })
    }

    /// The entry of a languageMap (expanded: `[{"@value", "@language"}]`) to return.
    fn choose<'a>(&self, entries: &'a [Value]) -> Option<&'a Value> {
        let tag_of = |e: &Value| e.get("@language").and_then(Value::as_str).unwrap_or("@none").to_ascii_lowercase();
        for pref in &self.preferences {
            if pref == "*" {
                return entries.first();
            }
            let mut range = pref.as_str();
            loop {
                if let Some(hit) = entries.iter().find(|e| tag_of(e) == range) {
                    return Some(hit);
                }
                match range.rfind('-') {
                    Some(cut) => range = &range[..cut],
                    None => break,
                }
            }
        }
        entries.first()
    }

    fn instance(&self, instance: &Value) -> Value {
        let Some(map) = instance.as_object() else { return instance.clone() };
        let is_language = map
            .get("@type")
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|x| x.as_str() == Some(LANGUAGEPROPERTY)));
        let entries = map.get(HAS_LANGUAGE_MAP).and_then(Value::as_array);
        let (true, Some(entries)) = (is_language, entries) else { return instance.clone() };
        let Some(chosen) = self.choose(entries) else { return instance.clone() };
        let mut out = map.clone();
        out.remove(HAS_LANGUAGE_MAP);
        out.insert("@type".into(), json!([PROPERTY]));
        out.insert(HAS_VALUE.into(), json!([{ "@value": chosen.get("@value").cloned().unwrap_or(Value::Null) }]));
        if let Some(language) = chosen.get("@language") {
            out.insert(LANG.into(), json!([{ "@value": language }]));
        }
        Value::Object(out)
    }

    /// Applies the filter to every LanguageProperty of an expanded entity.
    pub fn apply(&self, entity: &Expanded) -> Expanded {
        entity
            .iter()
            .map(|(key, value)| match value {
                Value::Array(instances) if !key.starts_with('@') => {
                    (key.clone(), Value::Array(instances.iter().map(|i| self.instance(i)).collect()))
                }
                _ => (key.clone(), value.clone()),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn street() -> Expanded {
        let v = json!({"@id": "urn:ngsi-ld:B:1", "https://example.org/street": [{"@type": [LANGUAGEPROPERTY],
            HAS_LANGUAGE_MAP: [{"@value": "Grand Place", "@language": "fr"}, {"@value": "Grote Markt", "@language": "nl"}]}]});
        v.as_object().unwrap().clone()
    }

    fn chosen(filter: &str) -> (Value, Value) {
        let out = LangFilter::parse(filter).unwrap().apply(&street());
        let i = &out["https://example.org/street"][0];
        (i[HAS_VALUE][0]["@value"].clone(), i[LANG][0]["@value"].clone())
    }

    #[test]
    fn preferences_choose_the_language() {
        assert_eq!(chosen("fr"), (json!("Grand Place"), json!("fr")));
        assert_eq!(chosen("nl"), (json!("Grote Markt"), json!("nl")));
        assert_eq!(chosen("fr-CH,fr"), (json!("Grand Place"), json!("fr")));
        assert_eq!(chosen("nl-BE"), (json!("Grote Markt"), json!("nl")), "lookup by truncation");
        assert_eq!(chosen("de;q=0.9,nl;q=0.8,*;q=0.5"), (json!("Grote Markt"), json!("nl")));
        assert_eq!(chosen("en;q=0.2,nl"), (json!("Grote Markt"), json!("nl")), "weights order the preferences");
        assert_eq!(chosen("*"), (json!("Grand Place"), json!("fr")));
        assert_eq!(chosen("de"), (json!("Grand Place"), json!("fr")), "no match: any supported language");
        let out = LangFilter::parse("fr").unwrap().apply(&street());
        assert_eq!(out["https://example.org/street"][0]["@type"], json!([PROPERTY]));
    }

    #[test]
    fn malformed_filters_are_refused() {
        for bad in ["", "fr;q=2", "fr;x=1", "f r", "toolongsubtag", "fr,,nl"] {
            assert!(LangFilter::parse(bad).is_err(), "{bad:?}");
        }
    }
}
