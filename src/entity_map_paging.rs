//! Query Entities over an EntityMap (ETSI GS CIM 009 V1.9.1 clauses 5.5.9.3, 4.3.6.7, 5.7.2.4,
//! 6.3.10 and Table 6.4.3.2-2), local scope only.
//!
//! The map fixes the candidates and their order when it is created. Each page re-checks the
//! filters of the request on the candidates it reaches, in map order, from `offset`:
//!
//! - an eligible candidate fills the page;
//! - a candidate that no longer fits, or no longer exists, is removed from the map;
//! - an Entity that newly matches is never added, since only the map's Entities are considered.
//!
//! Pages are filled to `limit` while candidates remain. Once a page is full, the scan goes on
//! only until the next eligible candidate, so the response knows whether another page exists.
//!
//! Entity identifiers in the request narrow the candidates to the map's Entities with those
//! identifiers, in map order (see [`targets`] and [`view`]); without identifiers every Entity of
//! the map is a candidate. Only candidates are checked, so only they can be removed: an Entity of
//! the map that the request does not target stays in it. An identifier the map does not hold
//! adds nothing.
//!
//! `offset` counts positions among the candidates as they stand when the request arrives. Removals happen
//! only at or after `offset`, among the candidates this request checked, so after the request the
//! page occupies positions `offset .. offset + page length` of the map. Its `next` link is
//! therefore `offset + limit`, which starts at the eligible candidate the scan stopped on: no
//! still-eligible candidate is skipped when an earlier one stops fitting. Its `prev` link is
//! `offset - limit`, which is filled forward like any page.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity;
use std::collections::HashSet;

/// Which of a map's Entities a request over it targets, by the Entity identifiers it gives.
#[derive(Debug, PartialEq)]
pub enum Targets {
    /// No identifier narrows the request: every Entity of the map.
    All,
    /// Only the map's Entities with one of these identifiers. An identifier the map does not
    /// hold targets nothing: only the map's Entities are considered (clause 5.5.14).
    Ids(HashSet<String>),
}

/// The targets of a request's selectors, each given as its Entity identifiers and a key for
/// what else it restricts (Entity Types and idPattern, expanded). Selectors are alternatives
/// (Table 5.2.33-1), and an identifier belongs to its own selector's restriction.
///
/// - No selector gives identifiers: [`Targets::All`].
/// - Every selector restricts the same way: a selector without identifiers targets the whole map
///   ([`Targets::All`]); otherwise the identifiers of all selectors together.
/// - Selectors that restrict differently while some give identifiers: None. Whether a map Entity
///   is targeted would then depend on its current Entity Types, so a page's positions could not
///   be fixed by the map and the identifiers alone; the caller refuses the request.
pub fn targets(selectors: &[(Vec<String>, String)]) -> Option<Targets> {
    if selectors.iter().all(|(ids, _)| ids.is_empty()) {
        return Some(Targets::All);
    }
    let first = &selectors[0].1;
    if selectors.iter().any(|(_, restriction)| restriction != first) {
        return None;
    }
    if selectors.iter().any(|(ids, _)| ids.is_empty()) {
        return Some(Targets::All);
    }
    Some(Targets::Ids(selectors.iter().flat_map(|(ids, _)| ids.iter().cloned()).collect()))
}

/// The map's Entities a request targets, in map order. Positions, `offset` and the links count
/// in this sequence.
pub fn view(candidates: &[String], targets: &Targets) -> Vec<String> {
    match targets {
        Targets::All => candidates.to_vec(),
        Targets::Ids(ids) => candidates.iter().filter(|id| ids.contains(*id)).cloned().collect(),
    }
}

/// The path of an EntityMap resource, as returned in the NGSILD-EntityMap header.
pub fn location(id: &str) -> String {
    format!("{PREFIX}{id}")
}

const PREFIX: &str = "/ngsi-ld/v1/entityMaps/";

/// The EntityMap id an NGSILD-EntityMap request header names, if it names a map of this broker:
/// the path returned in the response header, or that path under `base_url`. Any other URI is a
/// location this broker cannot resolve, so the caller treats the map as not found (clause
/// 5.7.2.4). A value that is not a URI at all is BadRequestData (Table 6.4.3.2-2).
pub fn id_from_location(value: &str, base_url: &str) -> NgsiResult<Option<String>> {
    let bad = || NgsiError::bad_data(format!("NGSILD-EntityMap must be the URI of an EntityMap, not {value:?}"));
    let value = value.trim();
    let ours = value
        .strip_prefix(PREFIX)
        .or_else(|| value.strip_prefix(base_url.trim_end_matches('/')).and_then(|rest| rest.strip_prefix(PREFIX)));
    match ours {
        Some(id) => entity::validate_uri(id).map(|_| Some(id.to_string())).map_err(|_| bad()),
        None => entity::validate_uri(value).map(|_| None).map_err(|_| bad()),
    }
}

/// What one page over a map's candidates found.
#[derive(Debug, PartialEq)]
pub struct Plan<T> {
    /// The eligible candidates of the page, in map order, at most `limit`.
    pub page: Vec<T>,
    /// Candidates checked and found not (or no longer) eligible, to remove from the map.
    pub removed: Vec<String>,
    /// Whether an eligible candidate follows the page.
    pub more: bool,
    /// How many candidates were checked.
    pub checked: usize,
}

/// Plans the page that starts at `offset` in `candidates`. `check` answers for one candidate:
/// `Some` with what the page holds when it is eligible, `None` when it is not or no longer
/// exists. It is called at most once per candidate, from `offset` onward, and never beyond the
/// first eligible candidate after a full page.
pub fn plan<T>(
    candidates: &[String],
    offset: usize,
    limit: usize,
    mut check: impl FnMut(&str) -> NgsiResult<Option<T>>,
) -> NgsiResult<Plan<T>> {
    let mut plan = Plan { page: Vec::new(), removed: Vec::new(), more: false, checked: 0 };
    for id in candidates.iter().skip(offset) {
        plan.checked += 1;
        match check(id)? {
            None => plan.removed.push(id.clone()),
            Some(_) if plan.page.len() >= limit => {
                plan.more = true;
                break;
            }
            Some(found) => plan.page.push(found),
        }
    }
    Ok(plan)
}

/// `count` over a map (clauses 6.3.13, 4.13): how many of `candidates` fit now, and which of
/// those at or after `offset` no longer fit, to remove. Every candidate is checked, since the
/// count is the total "regardless of how many entities are actually returned". One before
/// `offset` that no longer fits is counted out but kept: removing it would shift the positions
/// of the page the client is on; the page that reaches it removes it (clause 5.5.9.3: removal
/// "during pagination").
pub fn tally(
    candidates: &[String],
    offset: usize,
    mut fits: impl FnMut(&str) -> NgsiResult<bool>,
) -> NgsiResult<(usize, Vec<String>)> {
    let (mut count, mut removed) = (0, Vec::new());
    for (position, id) in candidates.iter().enumerate() {
        match fits(id)? {
            true => count += 1,
            false if position >= offset => removed.push(id.clone()),
            false => {}
        }
    }
    Ok((count, removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &str) -> Vec<String> {
        names.split_whitespace().map(|n| format!("urn:ngsi-ld:Hive:{n}")).collect()
    }

    /// Plans with the candidates named in `ineligible` failing the check; returns the short names
    /// of the page, of the removed and whether more follow, and the number of checks.
    fn run(roster: &str, offset: usize, limit: usize, ineligible: &str) -> (String, String, bool, usize) {
        let out: Vec<String> = ids(ineligible);
        let p =
            plan(&ids(roster), offset, limit, |id| Ok((!out.iter().any(|o| o == id)).then(|| id.to_string()))).unwrap();
        let short = |v: &[String]| v.iter().map(|i| i.rsplit(':').next().unwrap()).collect::<Vec<_>>().join(" ");
        (short(&p.page), short(&p.removed), p.more, p.checked)
    }

    #[test]
    fn pages_are_filled_in_map_order_and_know_whether_more_follow() {
        assert_eq!(run("a b c d e", 0, 2, ""), ("a b".into(), "".into(), true, 3));
        assert_eq!(run("a b c d e", 2, 2, ""), ("c d".into(), "".into(), true, 3));
        assert_eq!(run("a b c d e", 4, 2, ""), ("e".into(), "".into(), false, 1));
        assert_eq!(run("a b c d", 2, 2, ""), ("c d".into(), "".into(), false, 2));
        // An offset at or past the end is an empty last page.
        assert_eq!(run("a b", 2, 2, ""), ("".into(), "".into(), false, 0));
        assert_eq!(run("a b", 9, 2, ""), ("".into(), "".into(), false, 0));
    }

    #[test]
    fn candidates_that_no_longer_fit_are_removed_and_the_page_is_still_filled() {
        // c on the way and e in the lookahead no longer fit: the page is d f, g follows.
        assert_eq!(run("a b c d e f g", 2, 2, "c e"), ("d f".into(), "c e".into(), true, 5));
        // Nothing eligible after a full page: the last page, and every checked candidate goes.
        assert_eq!(run("a b c d e", 0, 2, "c d e"), ("a b".into(), "c d e".into(), false, 5));
        assert_eq!(run("a b c", 0, 2, "a b c"), ("".into(), "a b c".into(), false, 3));
    }

    #[test]
    fn a_candidate_before_the_offset_is_neither_checked_nor_removed() {
        // a stopped fitting after page one was served; page two still starts at c, so c is not
        // lost, and a stays until a page that reaches it checks it.
        assert_eq!(run("a b c d e", 2, 2, "a"), ("c d".into(), "".into(), true, 3));
        // Going back to offset 0: a is removed, the page is filled forward with b and c.
        assert_eq!(run("a b c d e", 0, 2, "a"), ("b c".into(), "a".into(), true, 4));
    }

    #[test]
    fn checking_stops_at_the_first_eligible_candidate_after_a_full_page() {
        let roster: Vec<String> = (0..10_000).map(|n| format!("urn:ngsi-ld:Hive:{n}")).collect();
        let mut calls = 0;
        let p = plan(&roster, 5_000, 3, |id| {
            calls += 1;
            Ok(Some(id.to_string()))
        })
        .unwrap();
        assert_eq!((p.page.len(), p.more, calls), (3, true, 4));
    }

    #[test]
    fn a_failing_check_fails_the_plan() {
        let e = plan(&ids("a b"), 0, 2, |_| -> NgsiResult<Option<()>> { Err(NgsiError::internal("store down")) })
            .unwrap_err();
        assert_eq!(e.detail, "store down");
    }

    #[test]
    fn identifiers_narrow_to_the_map_and_mixed_selectors_are_not_fixed_by_the_map() {
        let sel = |ids: &[&str], key: &str| (ids.iter().map(|i| i.to_string()).collect::<Vec<_>>(), key.to_string());
        let set = |ids: &[&str]| Targets::Ids(ids.iter().map(|i| i.to_string()).collect());
        assert_eq!(targets(&[sel(&[], "Hive")]), Some(Targets::All));
        assert_eq!(targets(&[sel(&[], "Hive"), sel(&[], "Apiary")]), Some(Targets::All));
        assert_eq!(targets(&[sel(&["a", "b"], "Hive")]), Some(set(&["a", "b"])));
        assert_eq!(targets(&[sel(&["a"], "Hive"), sel(&["b", "a"], "Hive")]), Some(set(&["a", "b"])));
        assert_eq!(targets(&[sel(&["a"], "Hive"), sel(&[], "Hive")]), Some(Targets::All));
        assert_eq!(targets(&[sel(&["a"], "Hive"), sel(&[], "Apiary")]), None);
        assert_eq!(targets(&[sel(&["a"], "Hive"), sel(&["b"], "Apiary")]), None);
        let roster = ids("e d c b a");
        assert_eq!(view(&roster, &Targets::All), roster);
        let picked = Targets::Ids(ids("a c z").into_iter().collect());
        assert_eq!(view(&roster, &picked), ids("c a"), "map order; z is not in the map");
    }

    #[test]
    fn a_tally_checks_every_candidate_and_removes_only_from_the_offset() {
        let out = ids("b e");
        let run = |offset| tally(&ids("a b c d e"), offset, |id| Ok(!out.iter().any(|o| o == id))).unwrap();
        assert_eq!(run(0), (3, ids("b e")));
        assert_eq!(run(2), (3, ids("e")), "b is before the offset: counted out, kept");
        assert_eq!(run(9), (3, vec![]));
        assert_eq!(tally(&[], 0, |_| Ok(true)).unwrap(), (0, vec![]));
    }

    #[test]
    fn locations() {
        let id = "urn:ngsi-ld:EntityMap:5f0c";
        assert_eq!(location(id), "/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:5f0c");
        let base = "https://broker.example.invalid/";
        assert_eq!(id_from_location(&location(id), base).unwrap().as_deref(), Some(id));
        let absolute = format!("https://broker.example.invalid{}", location(id));
        assert_eq!(id_from_location(&absolute, base).unwrap().as_deref(), Some(id));
        // Another broker's map, or a bare id, is a URI this broker cannot resolve.
        let elsewhere = format!("https://other.example.invalid{}", location(id));
        assert_eq!(id_from_location(&elsewhere, base).unwrap(), None);
        assert_eq!(id_from_location(id, base).unwrap(), None);
        for bad in ["", "entityMaps", "/ngsi-ld/v1/entityMaps/", "/ngsi-ld/v1/entityMaps/no id", "a b:c"] {
            assert_eq!(id_from_location(bad, base).unwrap_err().kind, crate::error::ErrorKind::BadRequestData, "{bad}");
        }
    }
}
