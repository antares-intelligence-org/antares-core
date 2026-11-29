//! The memory store's index on attribute values. What may be searched, and why the result is a
//! superset of the matches, is in [`crate::query::index`].

use crate::query::index::{Clause, Key, Probe};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::Arc;

/// For each attribute, its keys in order and the creation sequences of the entities with each.
#[derive(Default)]
pub(super) struct Values(BTreeMap<Arc<str>, BTreeMap<Key, BTreeSet<u64>>>);

impl Values {
    pub(super) fn add(&mut self, member: Arc<str>, keys: Vec<Key>, seq: u64) {
        let by_key = self.0.entry(member).or_default();
        for key in keys {
            by_key.entry(key).or_default().insert(seq);
        }
    }

    pub(super) fn remove(&mut self, member: &str, keys: &[Key], seq: u64) {
        let Some(by_key) = self.0.get_mut(member) else { return };
        for key in keys {
            if let Some(seqs) = by_key.get_mut(key) {
                seqs.remove(&seq);
                if seqs.is_empty() {
                    by_key.remove(key);
                }
            }
        }
        if by_key.is_empty() {
            self.0.remove(member);
        }
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The sequences of the entities that may meet the clause with the fewest, or `None` when no
    /// clause narrows the search to at most `worth` of them.
    pub(super) fn narrowest(&self, clauses: &[Clause], worth: usize) -> Option<BTreeSet<u64>> {
        let sized = clauses.iter().filter_map(|c| self.rows(c, worth).map(|n| (n, c)));
        let (_, clause) = sized.min_by_key(|(n, _)| *n)?;
        Some(self.ranges(clause).flatten().copied().collect())
    }

    /// The index rows of a clause, or `None` when they are more than `worth`.
    fn rows(&self, clause: &Clause, worth: usize) -> Option<usize> {
        let mut total = 0;
        for seqs in self.ranges(clause) {
            total += seqs.len();
            if total > worth {
                return None;
            }
        }
        Some(total)
    }

    fn ranges<'a>(&'a self, clause: &'a Clause) -> impl Iterator<Item = &'a BTreeSet<u64>> {
        clause.iter().flat_map(move |(member, probe)| {
            let by_key = self.0.get(member.as_str());
            let found = by_key
                .into_iter()
                .flat_map(move |m| bounds(probe).into_iter().flat_map(|b| m.range(b)).map(|(_, seqs)| seqs));
            // Entities with too many values to index are candidates of every search.
            found.chain(by_key.and_then(|m| m.get(&Key::Many)))
        })
    }
}

/// The key range of a probe, or `None` when it is empty (`BTreeMap::range` panics on a range that
/// ends before it starts).
fn bounds(probe: &Probe) -> Option<(Bound<Key>, Bound<Key>)> {
    use Bound::{Excluded, Included, Unbounded};
    let (start, end) = match probe {
        Probe::Equal(key) => (Included(key.clone()), Included(key.clone())),
        // Keys order as numbers, strings, booleans.
        Probe::Numbers(low, high) => (
            low.map_or(Unbounded, |n| Included(Key::Number(n))),
            high.map_or_else(|| Excluded(Key::Text(String::new())), |n| Included(Key::Number(n))),
        ),
        Probe::Texts(low, high) => (
            Included(Key::Text(low.clone().unwrap_or_default())),
            high.as_ref().map_or_else(|| Excluded(Key::Bool(false)), |text| Included(Key::Text(text.clone()))),
        ),
    };
    match (&start, &end) {
        (Included(a), Included(b) | Excluded(b)) if a > b => None,
        _ => Some((start, end)),
    }
}
