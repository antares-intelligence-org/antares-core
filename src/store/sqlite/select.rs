//! Translation of a compiled NGSI-LD filter into one SQL statement over the store's indexes.

use super::values::{self, ValueIndex};
use crate::query::index::{Clause, Probe};
use crate::query::{EntityFilter, TypeExpr};
use rusqlite::types::Value as Sql;

/// Builds the FROM/WHERE clause that selects candidate entities on the indexes. Every condition
/// of the filter that can be decided without the entity body is in the WHERE clause; a driving
/// index (type, then location, then the tenant's entities) narrows the rows SQLite visits.
/// Parameters are numbered (`?N`), so they can be bound in any order; `?1` is the tenant.
pub(super) struct Selection {
    pub(super) params: Vec<Sql>,
}

pub(super) const TENANT_ID: &str = "(SELECT id FROM names WHERE iri = ?1)";

impl Selection {
    pub(super) fn new(tenant: &str) -> Self {
        Self { params: vec![Sql::Text(tenant.to_string())] }
    }

    fn bind(&mut self, value: impl Into<Sql>) -> String {
        self.params.push(value.into());
        format!("?{}", self.params.len())
    }

    fn name_id(&mut self, iri: &str) -> String {
        format!("(SELECT id FROM names WHERE iri = {})", self.bind(iri.to_string()))
    }

    fn type_condition(&mut self, expr: &TypeExpr) -> String {
        match expr {
            TypeExpr::Name(n) => format!(
                "EXISTS (SELECT 1 FROM entity_types t WHERE t.tenant = e.tenant AND t.type = {} AND t.seq = e.seq)",
                self.name_id(n)
            ),
            TypeExpr::And(items) => {
                let parts: Vec<String> = items.iter().map(|i| self.type_condition(i)).collect();
                format!("({})", parts.join(" AND "))
            }
            TypeExpr::Or(items) => {
                let parts: Vec<String> = items.iter().map(|i| self.type_condition(i)).collect();
                format!("({})", parts.join(" OR "))
            }
        }
    }

    /// Type names such that every entity matching `expr` has at least one of them: all names of
    /// an OR, any one branch of an AND.
    fn driving_types(expr: &TypeExpr, out: &mut Vec<String>) {
        match expr {
            TypeExpr::Name(n) => out.push(n.clone()),
            TypeExpr::Or(items) => items.iter().for_each(|i| Self::driving_types(i, out)),
            TypeExpr::And(items) => {
                if let Some(first) = items.first() {
                    Self::driving_types(first, out);
                }
            }
        }
    }

    fn selectors(&mut self, filter: &EntityFilter) -> Option<String> {
        let mut alternatives = Vec::new();
        for selector in &filter.selectors {
            let mut part = Vec::new();
            if !selector.ids().is_empty() {
                let marks: Vec<String> = selector.ids().iter().map(|id| self.bind(id.clone())).collect();
                part.push(format!("e.id IN ({})", marks.join(", ")));
            }
            if let Some(re) = selector.id_pattern() {
                part.push(format!("regexp({}, e.id)", self.bind(re.as_str().to_string())));
            }
            if let Some(types) = selector.types() {
                part.push(self.type_condition(types));
            }
            alternatives.push(if part.is_empty() { "1".to_string() } else { format!("({})", part.join(" AND ")) });
        }
        (!alternatives.is_empty()).then(|| format!("({})", alternatives.join(" OR ")))
    }

    /// Ordered union of index ranges (`table`.`column` = each name) for one tenant: the seqs of
    /// entities with any of the names, in creation order.
    fn ranges(&mut self, table: &str, column: &str, names: &[String]) -> String {
        let mut names = names.to_vec();
        names.sort();
        names.dedup();
        let ranges: Vec<String> = names
            .iter()
            .map(|n| format!("SELECT seq FROM {table} WHERE tenant = {TENANT_ID} AND {column} = {}", self.name_id(n)))
            .collect();
        match ranges.as_slice() {
            [single] => single.clone(),
            _ => format!("{} ORDER BY seq", ranges.join(" UNION ")),
        }
    }

    fn joined(rows: String) -> String {
        format!("({rows}) d CROSS JOIN entities e ON e.seq = d.seq")
    }

    /// Type names of an expression made of names and ORs only (None if it has an AND).
    fn any_of(expr: &TypeExpr, out: &mut Vec<String>) -> Option<()> {
        match expr {
            TypeExpr::Name(n) => out.push(n.clone()),
            TypeExpr::Or(items) => items.iter().try_for_each(|i| Self::any_of(i, out))?,
            TypeExpr::And(_) => return None,
        }
        Some(())
    }

    /// When one index range is the whole selection (a list of types, a list of attribute names,
    /// or the tenant), the seqs of the selection as `<rows> e`, so a page and a count need only
    /// that index and bodies are read for the page alone. None when anything else applies.
    pub(super) fn exact(&mut self, filter: &EntityFilter) -> Option<String> {
        if filter.needs_body() {
            return None;
        }
        let rows = match (filter.selectors.as_slice(), &filter.attrs) {
            ([], None) => format!("SELECT seq FROM entities WHERE tenant = {TENANT_ID}"),
            ([], Some(attrs)) => self.ranges("entity_members", "member", attrs),
            ([only], None) if only.ids().is_empty() && only.id_pattern().is_none() => {
                let mut names = Vec::new();
                Self::any_of(only.types()?, &mut names)?;
                self.ranges("entity_types", "type", &names)
            }
            _ => return None,
        };
        Some(format!("({rows}) e"))
    }

    /// The index ranges of `entity_values` that hold every entity meeting `clause`, one SELECT of
    /// `seq` each. The range of entities with too many values to index is always among them.
    pub(super) fn value_ranges(&mut self, clause: &Clause) -> Vec<String> {
        let mut out = Vec::new();
        let mut members: Vec<&String> = clause.iter().map(|(m, _)| m).collect();
        members.sort();
        members.dedup();
        for member in members {
            let id = self.name_id(member);
            let base = format!("SELECT seq FROM entity_values WHERE tenant = {TENANT_ID} AND member = {id} AND value");
            let mut equal = vec![values::MANY.to_string()];
            for (_, probe) in clause.iter().filter(|(m, _)| m == member) {
                match probe {
                    Probe::Equal(key) => equal.push(self.bind(values::sql(key))),
                    Probe::Numbers(low, high) => {
                        let low = low.map(|n| format!(" >= {}", self.bind(n)));
                        // Every number is below every string.
                        let high = high.map_or("value < ''".to_string(), |n| format!("value <= {}", self.bind(n)));
                        out.push(match low {
                            Some(low) => format!("{base}{low} AND {high}"),
                            None => format!("{base}{}", &high["value".len()..]),
                        });
                    }
                    Probe::Texts(low, high) => {
                        let low = self.bind(low.clone().unwrap_or_default());
                        // Every string is below every blob.
                        let high = match high {
                            Some(text) => format!("<= {}", self.bind(text.clone())),
                            None => "< x''".to_string(),
                        };
                        out.push(format!("{base} >= {low} AND value {high}"));
                    }
                }
            }
            // One range per key keeps each in creation order; many keys are looked up together.
            match equal.len() <= values::SEPARATE_KEYS {
                true => out.extend(equal.iter().map(|k| format!("{base} = {k}"))),
                false => out.push(format!("{base} IN ({})", equal.join(", "))),
            }
        }
        out
    }

    /// A test of one entity row (`e`) against a clause of keys only, by primary key.
    fn value_condition(&mut self, clause: &Clause) -> Option<String> {
        if clause.is_empty() {
            // A condition nothing can meet, such as a Relationship with no target found.
            return Some("0".to_string());
        }
        let mut parts = Vec::new();
        for (member, probe) in clause {
            let Probe::Equal(key) = probe else { return None };
            let (id, key) = (self.name_id(member), self.bind(values::sql(key)));
            parts.push(format!(
                "EXISTS (SELECT 1 FROM entity_values v WHERE v.tenant = e.tenant AND v.member = {id} AND v.value IN ({key}, {}) AND v.seq = e.seq)",
                values::MANY
            ));
        }
        Some(format!("({})", parts.join(" OR ")))
    }

    /// The rows SQLite starts from, joined in this order (`CROSS JOIN` fixes the order, so the
    /// planner cannot fall back to scanning the tenant's entities), the column that gives
    /// creation order, and whether the location box is already applied. In order of preference:
    /// the ids of a single selector (id index); the location box (R*Tree, usually the most
    /// selective restriction, matches sorted afterwards); the values `q` compares with (the ranges
    /// of `values`, merged in creation order); the types of a single selector (one
    /// ordered range per type, merged, so a page can stop at LIMIT); the attribute names; else
    /// the tenant's entities.
    fn driver(
        &mut self,
        filter: &EntityFilter,
        location: Option<&str>,
        values: &ValueIndex,
    ) -> (String, &'static str, bool) {
        let single = match filter.selectors.as_slice() {
            [only] => Some(only),
            _ => None,
        };
        if single.is_some_and(|s| !s.ids().is_empty()) {
            return ("entities e INDEXED BY entities_by_id".to_string(), "e.seq", false);
        }
        if let Some(boxed) = location {
            return (format!("({boxed}) d CROSS JOIN entities e ON e.seq = d.seq"), "e.seq", true);
        }
        if let Some(clause) = &values.driver {
            let rows = match clause.is_empty() {
                // A condition nothing can meet, such as a Relationship with no target found.
                true => "SELECT seq FROM entity_values WHERE 0".to_string(),
                // An entity can be in several ranges, and more than once in one of many keys.
                false => match self.value_ranges(clause).as_slice() {
                    [single] => format!("SELECT DISTINCT seq FROM ({single}) ORDER BY seq"),
                    several => format!("{} ORDER BY seq", several.join(" UNION ")),
                },
            };
            return (Self::joined(rows), "d.seq", false);
        }
        if let Some(types) = single.and_then(|s| s.types()) {
            let mut names = Vec::new();
            Self::driving_types(types, &mut names);
            return (Self::joined(self.ranges("entity_types", "type", &names)), "d.seq", false);
        }
        if filter.selectors.is_empty()
            && let Some(attrs) = &filter.attrs
        {
            return (Self::joined(self.ranges("entity_members", "member", attrs)), "d.seq", false);
        }
        ("entities e INDEXED BY entities_by_tenant".to_string(), "e.seq", false)
    }

    /// Returns `<from> WHERE <conditions>` with `e` bound to the entities table, and the
    /// column to order by.
    pub(super) fn build(&mut self, filter: &EntityFilter, values: &ValueIndex) -> (String, &'static str) {
        let mut conditions = vec![format!("e.tenant = {TENANT_ID}")];
        conditions.extend(self.selectors(filter));
        if let Some(attrs) = &filter.attrs {
            let ids: Vec<String> = attrs.iter().map(|a| self.name_id(a)).collect();
            conditions.push(format!(
                "EXISTS (SELECT 1 FROM entity_members m WHERE m.tenant = e.tenant AND m.member IN ({}) AND m.seq = e.seq)",
                ids.join(", ")
            ));
        }
        // Entities whose `location` box intersects the query's search box; the exact geometry
        // test runs on the body afterwards.
        let location = filter
            .geo
            .as_ref()
            .filter(|g| g.property == crate::model::vocab::LOCATION)
            .and_then(|g| g.search_box())
            .map(|[x0, y0, x1, y1]| {
                format!(
                    "SELECT seq FROM entity_locations WHERE min_x <= {} AND max_x >= {} AND min_y <= {} AND max_y >= {}",
                    self.bind(x1),
                    self.bind(x0),
                    self.bind(y1),
                    self.bind(y0)
                )
            });
        for clause in &values.conditions {
            conditions.extend(self.value_condition(clause));
        }
        let (from, order, located) = self.driver(filter, location.as_deref(), values);
        if let Some(boxed) = location.filter(|_| !located) {
            conditions.push(format!("e.seq IN ({boxed})"));
        }
        (format!("{from} WHERE {}", conditions.join(" AND ")), order)
    }
}
