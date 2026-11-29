//! expandValues parsing and the choice of coercion (clauses 4.9, 5.5.7).

use super::*;
use crate::error::ErrorKind;
use serde_json::json;

#[test]
fn the_list_holds_attribute_names() {
    assert_eq!(parse_list("mode", "expandValues").unwrap(), ["mode"]);
    assert_eq!(parse_list("mode, operator ,tx:line", "expandValues").unwrap(), ["mode", "operator", "tx:line"]);
    assert_eq!(parse_list("https://vocab.example.invalid/t#mode", "expandValues").unwrap().len(), 1);
    for bad in ["", "mode,", ",mode", "mode,,operator", "9mode", "mo de", "mode;operator"] {
        let err = parse_list(bad, "expandValues").unwrap_err();
        assert_eq!(err.kind, ErrorKind::BadRequestData, "{bad:?}");
    }
}

#[test]
fn the_member_is_a_string() {
    assert!(from_member(None).unwrap().is_empty());
    assert_eq!(from_member(Some(&json!("mode,operator"))).unwrap(), ["mode", "operator"]);
    for bad in [json!(["mode"]), json!(1), json!(null), json!({"mode": true})] {
        assert_eq!(from_member(Some(&bad)).unwrap_err().kind, ErrorKind::BadRequestData, "{bad}");
    }
}

#[test]
fn the_coercion_follows_the_compared_member() {
    let mut x = Expansions::new();
    x.insert("tram".into(), Coerced { vocab: "https://v.example.invalid/m#Tram".into(), id: "tram".into() });
    assert_eq!(effective(Some(&x), Coercion::Vocab, "tram"), "https://v.example.invalid/m#Tram");
    assert_eq!(effective(Some(&x), Coercion::Id, "tram"), "tram");
    assert_eq!(effective(Some(&x), Coercion::Literal, "tram"), "tram", "a literal is not coerced");
    assert_eq!(effective(None, Coercion::Vocab, "tram"), "tram", "an unlisted attribute is not coerced");
    assert_eq!(effective(Some(&x), Coercion::Vocab, "bus"), "bus", "a value never collected stays");
}

#[test]
fn only_strings_on_listed_terms_are_collected() {
    let query: Query = r#"mode=="tram","md:Ferry";level==3;mode!=md:Bus;label=="tram";mode~=^t;mode=="a".."c";mode<"z""#
        .parse()
        .unwrap();
    let listed = |t: &ngsi_ld::query::q::QueryTerm| t.path.to_string() == "mode";
    let mut out = Vec::new();
    literals(&query, &listed, &mut out);
    assert_eq!(out, ["tram", "md:Ferry", "md:Bus", "a", "c", "z"]);
}
