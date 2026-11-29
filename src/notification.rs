//! Notification payload members for deletions (clause 5.8.6).
//!
//! An entity deletion is notified with the entity id and type and only `deletedAt` (with
//! `createdAt` and `modifiedAt` when `notification.sysAttrs` is set). A deleted attribute is
//! notified as `"name": "urn:ngsi-ld:null"`, unless more information is required: a datasetId,
//! the system attributes, a previous value, or instances of the attribute that survive the write
//! (then the key holds the survivors). Each deleted instance is then an object whose value, object
//! or languageMap is NGSI-LD Null. Only instances of the subscription's datasetIds are notified.
//!
//! With `notification.showChanges`, each instance that a write modified or deleted also carries its
//! value from before the write as `previousValue`, `previousObject`, `previousLanguageMap` and so
//! on (clauses 4.5.x, 5.2.14.1), taken from the rendering of the entity before the write; an
//! instance the write left unchanged carries none.

use crate::change::{ChangeEvent, Diff};
use crate::error::NgsiResult;
use crate::ld::{Ld, LdContext};
use crate::model::entity::{Expanded, dataset_id, datetime_value};
use crate::model::vocab::*;
use crate::render::{self, RenderOptions};
use serde_json::{Map, Value, json};

/// The members that carry an attribute's value, with the member that carries its previous value.
const VALUE_MEMBERS: [(&str, &str); 7] = [
    ("value", "previousValue"),
    ("object", "previousObject"),
    ("languageMap", "previousLanguageMap"),
    ("json", "previousJson"),
    ("vocab", "previousVocab"),
    ("valueList", "previousValueList"),
    ("objectList", "previousObjectList"),
];

fn instances_of(attribute: &Value) -> Vec<&Map<String, Value>> {
    match attribute {
        Value::Array(items) => items.iter().filter_map(Value::as_object).collect(),
        Value::Object(one) => vec![one],
        _ => Vec::new(),
    }
}

/// Adds to `instance` (rendered) the previous value of the instance of `before` (the rendered
/// attribute before the write) with the same datasetId.
fn add_previous(instance: &mut Map<String, Value>, before: Option<&Value>) {
    let dataset = instance.get("datasetId").cloned();
    let Some(held) = before.into_iter().flat_map(instances_of).find(|i| i.get("datasetId").cloned() == dataset) else {
        return;
    };
    if let Some((member, previous)) = VALUE_MEMBERS.iter().find(|(m, _)| held.contains_key(*m)) {
        instance.insert((*previous).into(), held[*member].clone());
    }
}

/// The entity before the write, rendered as the notification renders entities, without system
/// attributes; `None` without `showChanges` or without a previous state.
pub async fn before(
    ld: &Ld,
    entity: Option<&Expanded>,
    ctx: &LdContext,
    options: &RenderOptions,
    show_changes: bool,
) -> NgsiResult<Option<Map<String, Value>>> {
    match entity {
        Some(entity) if show_changes && !options.key_values => {
            let plain = RenderOptions { sys_attrs: false, ..options.clone() };
            render::entity(ld, entity, ctx, &plain).await.map(Some)
        }
        _ => Ok(None),
    }
}

/// Adds the previous value to each instance that the write modified (clause 5.2.14.1: "in case
/// of modifications and deletions"). An instance of a modified attribute that the write left as it
/// was, such as a datasetId sibling of a deleted instance, gets none.
pub async fn with_previous(
    ld: &Ld,
    mut rendered: Map<String, Value>,
    diff: &Diff,
    event: &ChangeEvent,
    before: &Map<String, Value>,
    ctx: &LdContext,
) -> NgsiResult<Map<String, Value>> {
    for iri in &diff.updated {
        let key = ld.compact_iri(iri, ctx).await?;
        let instances: Vec<&mut Map<String, Value>> = match rendered.get_mut(&key) {
            Some(Value::Object(one)) => vec![one],
            Some(Value::Array(items)) => items.iter_mut().filter_map(Value::as_object_mut).collect(),
            _ => Vec::new(),
        };
        for instance in instances {
            let dataset = instance.get("datasetId").and_then(Value::as_str).map(str::to_string);
            if crate::change::instance_changed(event.before.as_deref(), &event.after, iri, dataset.as_deref()) {
                add_previous(instance, before.get(&key));
            }
        }
    }
    Ok(rendered)
}

pub async fn deleted_entity(
    ld: &Ld,
    event: &ChangeEvent,
    ctx: &LdContext,
    options: &RenderOptions,
    show_changes: bool,
) -> NgsiResult<Map<String, Value>> {
    let mut shell = Expanded::new();
    for key in ["@id", "@type"] {
        if let Some(v) = event.after.get(key) {
            shell.insert(key.into(), v.clone());
        }
    }
    shell.insert(DELETED_AT.into(), datetime_value(&event.at));
    if options.sys_attrs {
        for key in [CREATED_AT, MODIFIED_AT] {
            if let Some(v) = event.after.get(key) {
                shell.insert(key.into(), v.clone());
            }
        }
    }
    let shown = RenderOptions { sys_attrs: true, ..RenderOptions::default() };
    let mut rendered = render::entity(ld, &shell, ctx, &shown).await?;
    // With showChanges, every attribute is notified as deleted, with its previous value.
    if let Some(before) = before(ld, Some(&event.after), ctx, options, show_changes).await? {
        for (iri, attribute) in event.after.iter().filter(|(k, _)| !crate::model::entity::is_entity_member(k)) {
            if !options.shows(iri) {
                continue;
            }
            let key = ld.compact_iri(iri, ctx).await?;
            let mut nulls = Vec::new();
            for instance in attribute.as_array().into_iter().flatten().filter(|i| options.shows_dataset(dataset_id(i)))
            {
                let mut null = null_instance(ld, instance, &event.at, ctx, options.sys_attrs).await?;
                if let Some(null) = null.as_object_mut() {
                    add_previous(null, before.get(&key));
                }
                nulls.push(null);
            }
            if nulls.is_empty() {
                continue;
            }
            let value = if nulls.len() == 1 { nulls.remove(0) } else { Value::Array(nulls) };
            rendered.insert(key, value);
        }
    }
    Ok(rendered)
}

/// The member that carries an attribute's value, by attribute type, with its Null.
fn null_member(instance: &Value) -> (&'static str, Value) {
    let types: Vec<&str> = instance
        .get("@type")
        .and_then(Value::as_array)
        .map(|t| t.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let null = json!(NGSI_NULL);
    if types.contains(&RELATIONSHIP) {
        ("object", null)
    } else if types.contains(&LANGUAGEPROPERTY) {
        ("languageMap", json!({"@none": NGSI_NULL}))
    } else if types.contains(&VOCABPROPERTY) {
        ("vocab", null)
    } else if types.contains(&LISTPROPERTY) {
        ("valueList", json!([NGSI_NULL]))
    } else if types.contains(&LISTRELATIONSHIP) {
        // Clause 4.5.22.2: "an array consisting of a single NGSI-LD Null" encodes a deleted
        // ListRelationship in notifications, in the normalized representation as in the concise.
        ("objectList", json!([NGSI_NULL]))
    } else if types.contains(&JSONPROPERTY) {
        ("json", null)
    } else {
        ("value", null)
    }
}

async fn null_instance(ld: &Ld, instance: &Value, at: &str, ctx: &LdContext, sys_attrs: bool) -> NgsiResult<Value> {
    let mut out = Map::new();
    if let Some(t) = instance.get("@type").and_then(Value::as_array).and_then(|t| t.first()).and_then(Value::as_str) {
        out.insert("type".into(), json!(ld.compact_iri(t, ctx).await?));
    }
    let (member, null) = null_member(instance);
    out.insert(member.into(), null);
    if let Some(ds) = dataset_id(instance) {
        out.insert("datasetId".into(), json!(ds));
    }
    if sys_attrs {
        if let Some(created) = crate::model::entity::created_at(instance) {
            out.insert("createdAt".into(), json!(created));
        }
        out.insert("modifiedAt".into(), json!(at));
        out.insert("deletedAt".into(), json!(at));
    }
    Ok(Value::Object(out))
}

/// Adds the attributes (or attribute instances) a write deleted to a rendered entity.
pub async fn with_deleted(
    ld: &Ld,
    mut rendered: Map<String, Value>,
    diff: &Diff,
    event: &ChangeEvent,
    ctx: &LdContext,
    options: &RenderOptions,
    before: Option<&Map<String, Value>>,
) -> NgsiResult<Map<String, Value>> {
    for deleted in &diff.deleted {
        if !options.shows(&deleted.attribute) {
            continue;
        }
        // Only the instances of the subscription's datasetIds are notified (clause 5.8.6).
        let shown: Vec<&Value> = deleted.instances.iter().filter(|i| options.shows_dataset(dataset_id(i))).collect();
        if shown.is_empty() {
            continue;
        }
        let key = ld.compact_iri(&deleted.attribute, ctx).await?;
        // Clause 5.8.6: the bare `"name": "urn:ngsi-ld:null"` stands for a deleted attribute.
        // When instances of it survive (in what the notification shows), the key holds them, and
        // each deleted instance is an object whose value is NGSI-LD Null; so too with a datasetId,
        // sysAttrs or showChanges.
        let survivors = rendered.contains_key(&key);
        let detailed =
            options.sys_attrs || before.is_some() || survivors || shown.iter().any(|i| dataset_id(i).is_some());
        if !detailed {
            rendered.insert(key, json!(NGSI_NULL));
            continue;
        }
        let mut nulls = Vec::new();
        for instance in shown {
            let mut null = null_instance(ld, instance, &event.at, ctx, options.sys_attrs).await?;
            if let Some(null) = null.as_object_mut() {
                add_previous(null, before.and_then(|b| b.get(&key)));
            }
            nulls.push(null);
        }
        let merged = match rendered.remove(&key) {
            None => nulls,
            Some(Value::Array(mut kept)) => {
                kept.extend(nulls);
                kept
            }
            Some(one) => std::iter::once(one).chain(nulls).collect(),
        };
        let value =
            if merged.len() == 1 { merged.into_iter().next().unwrap_or_default() } else { Value::Array(merged) };
        rendered.insert(key, value);
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::{ChangeKind, diff};
    use std::sync::Arc;

    async fn setup() -> (Ld, LdContext) {
        let ld = Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
        let ctx = ld.core();
        (ld, ctx)
    }

    async fn expand(ld: &Ld, ctx: &LdContext, v: Value) -> Expanded {
        crate::ops::create(&ld.expand_object(v.as_object().unwrap(), ctx).await.unwrap(), "2026-01-01T00:00:00Z")
    }

    fn event(kind: ChangeKind, before: &Expanded, after: &Expanded) -> ChangeEvent {
        ChangeEvent {
            tenant: String::new(),
            kind,
            before: Some(Arc::new(before.clone())),
            after: Arc::new(after.clone()),
            at: "2026-01-02T00:00:00Z".into(),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_deleted_attribute_is_null_and_detailed_only_when_needed() {
        let (ld, ctx) = setup().await;
        let before = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:B:1", "type": "B",
            "name": {"type": "Property", "value": "x"},
            "street": {"type": "LanguageProperty", "languageMap": {"fr": "rue"}},
            "ward": [{"type": "Property", "value": 1}, {"type": "Property", "value": 2, "datasetId": "urn:ds:b"}]}),
        )
        .await;
        let after = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:B:1", "type": "B",
            "ward": {"type": "Property", "value": 1}}),
        )
        .await;
        let ev = event(ChangeKind::Modified, &before, &after);
        let d = diff(Some(&before), &after);
        let plain = RenderOptions::default();
        let rendered = render::entity(&ld, &after, &ctx, &plain).await.unwrap();
        let out = with_deleted(&ld, rendered, &d, &ev, &ctx, &plain, None).await.unwrap();
        assert_eq!(out["name"], json!(NGSI_NULL), "only the key and the Null without datasetId or sysAttrs");
        assert_eq!(out["street"], json!(NGSI_NULL));
        let wards = out["ward"].as_array().unwrap();
        assert_eq!(wards.len(), 2, "the kept instance and the deleted one");
        assert!(wards.contains(&json!({"type": "Property", "value": NGSI_NULL, "datasetId": "urn:ds:b"})));

        let sys = RenderOptions { sys_attrs: true, ..RenderOptions::default() };
        let rendered = render::entity(&ld, &after, &ctx, &sys).await.unwrap();
        let out = with_deleted(&ld, rendered, &d, &ev, &ctx, &sys, None).await.unwrap();
        assert_eq!(out["street"]["languageMap"], json!({"@none": NGSI_NULL}));
        assert_eq!(out["street"]["deletedAt"], json!("2026-01-02T00:00:00Z"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_deleted_entity_is_notified_with_deleted_at_only() {
        let (ld, ctx) = setup().await;
        let gone = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:B:1", "type": "B", "name": {"type": "Property", "value": "x"}}),
        )
        .await;
        let ev = event(ChangeKind::Deleted, &gone, &gone);
        let out = deleted_entity(&ld, &ev, &ctx, &RenderOptions::default(), false).await.unwrap();
        let keys: Vec<&str> = out.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["id", "type", "deletedAt"]);
        let with_sys =
            deleted_entity(&ld, &ev, &ctx, &RenderOptions { sys_attrs: true, ..RenderOptions::default() }, false)
                .await
                .unwrap();
        assert!(with_sys.contains_key("createdAt") && with_sys.contains_key("modifiedAt"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn show_changes_adds_the_previous_values() {
        let (ld, ctx) = setup().await;
        let before = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:Ward:w1", "type": "Ward",
            "occupancy": {"type": "Property", "value": 11},
            "label": {"type": "LanguageProperty", "languageMap": {"en": "North wing", "fr": "Aile nord"}},
            "nurse": {"type": "Relationship", "object": "urn:ngsi-ld:Person:n1"}}),
        )
        .await;
        let after = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:Ward:w1", "type": "Ward",
            "occupancy": {"type": "Property", "value": 12},
            "nurse": {"type": "Relationship", "object": "urn:ngsi-ld:Person:n1"}}),
        )
        .await;
        let ev = event(ChangeKind::Modified, &before, &after);
        let d = diff(Some(&before), &after);
        let plain = RenderOptions::default();
        let held = super::before(&ld, Some(&before), &ctx, &plain, true).await.unwrap().unwrap();
        assert!(super::before(&ld, Some(&before), &ctx, &plain, false).await.unwrap().is_none());
        let rendered = render::entity(&ld, &after, &ctx, &plain).await.unwrap();
        let out = with_previous(&ld, rendered, &d, &ev, &held, &ctx).await.unwrap();
        assert_eq!(out["occupancy"]["previousValue"], json!(11));
        assert!(out["nurse"].get("previousObject").is_none(), "an unchanged attribute has no previous value");
        let out = with_deleted(&ld, out, &d, &ev, &ctx, &plain, Some(&held)).await.unwrap();
        assert_eq!(out["label"]["languageMap"], json!({"@none": NGSI_NULL}));
        assert_eq!(out["label"]["previousLanguageMap"], json!({"en": "North wing", "fr": "Aile nord"}));

        let gone = event(ChangeKind::Deleted, &after, &after);
        let out = deleted_entity(&ld, &gone, &ctx, &plain, true).await.unwrap();
        assert_eq!(out["occupancy"], json!({"type": "Property", "value": NGSI_NULL, "previousValue": 12}));
        assert_eq!(
            out["nurse"],
            json!({"type": "Relationship", "object": NGSI_NULL, "previousObject": "urn:ngsi-ld:Person:n1"})
        );
        assert!(out.contains_key("deletedAt"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_deleted_list_relationship_is_an_array_holding_one_ngsi_ld_null() {
        // Clause 4.5.22.2: an array consisting of a single NGSI-LD Null encodes a deleted
        // ListRelationship in notifications; previousObjectList has the representation of
        // objectList (Relationship Objects, in order, repeats kept).
        let (ld, ctx) = setup().await;
        let bay = |n: u32| format!("urn:ngsi-ld:Bay:{n}");
        let route = |bays: &[u32]| Value::Array(bays.iter().map(|n| json!({"object": bay(*n)})).collect());
        let before = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:Ward:w2", "type": "Ward",
            "stretcherRoute": [{"type": "ListRelationship", "objectList": route(&[3, 1, 3])},
                {"type": "ListRelationship", "objectList": route(&[8]), "datasetId": "urn:ngsi-ld:Dataset:night"}],
            "beds": {"type": "ListProperty", "valueList": [4, 2]},
            "nurse": {"type": "Relationship", "object": "urn:ngsi-ld:Person:n2"}}),
        )
        .await;
        let after = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:Ward:w2", "type": "Ward",
            "nurse": {"type": "Relationship", "object": "urn:ngsi-ld:Person:n2"}}),
        )
        .await;
        let ev = event(ChangeKind::Modified, &before, &after);
        let d = diff(Some(&before), &after);
        let plain = RenderOptions::default();
        let held = super::before(&ld, Some(&before), &ctx, &plain, true).await.unwrap().unwrap();
        let rendered = render::entity(&ld, &after, &ctx, &plain).await.unwrap();
        let out = with_deleted(&ld, rendered.clone(), &d, &ev, &ctx, &plain, Some(&held)).await.unwrap();
        let routes = out["stretcherRoute"].as_array().unwrap();
        assert!(
            routes.contains(&json!({"type": "ListRelationship", "objectList": [NGSI_NULL],
            "previousObjectList": route(&[3, 1, 3])})),
            "{routes:?}"
        );
        assert!(
            routes.contains(&json!({"type": "ListRelationship", "objectList": [NGSI_NULL],
            "previousObjectList": route(&[8]), "datasetId": "urn:ngsi-ld:Dataset:night"})),
            "{routes:?}"
        );
        assert_eq!(out["beds"], json!({"type": "ListProperty", "valueList": [NGSI_NULL], "previousValueList": [4, 2]}));
        assert_eq!(out["nurse"], json!({"type": "Relationship", "object": "urn:ngsi-ld:Person:n2"}));
        // Without showChanges or a datasetId, only the name and the bare Null (clause 5.8.6).
        let only = expand(
            &ld,
            &ctx,
            json!({"id": "urn:ngsi-ld:Ward:w2", "type": "Ward",
            "stretcherRoute": {"type": "ListRelationship", "objectList": route(&[5])},
            "nurse": {"type": "Relationship", "object": "urn:ngsi-ld:Person:n2"}}),
        )
        .await;
        let d = diff(Some(&only), &after);
        let ev = event(ChangeKind::Modified, &only, &after);
        let out = with_deleted(&ld, rendered, &d, &ev, &ctx, &plain, None).await.unwrap();
        assert_eq!(out["stretcherRoute"], json!(NGSI_NULL));
        // Entity deletion with showChanges: the ListRelationship is the same Null array.
        let gone = event(ChangeKind::Deleted, &only, &only);
        let out = deleted_entity(&ld, &gone, &ctx, &plain, true).await.unwrap();
        assert_eq!(
            out["stretcherRoute"],
            json!({"type": "ListRelationship", "objectList": [NGSI_NULL], "previousObjectList": route(&[5])})
        );
        assert_eq!(
            out["nurse"],
            json!({"type": "Relationship", "object": NGSI_NULL, "previousObject": "urn:ngsi-ld:Person:n2"})
        );
    }
}
