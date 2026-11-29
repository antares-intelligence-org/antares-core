//! Expanded IRIs of the NGSI-LD core vocabulary that the broker reads or writes directly.

pub const NGSI: &str = "https://uri.etsi.org/ngsi-ld/";
pub const DEFAULT_CONTEXT_PREFIX: &str = "https://uri.etsi.org/ngsi-ld/default-context/";
pub const GEOJSON: &str = "https://purl.org/geojson/vocab#";

pub const PROPERTY: &str = "https://uri.etsi.org/ngsi-ld/Property";
pub const RELATIONSHIP: &str = "https://uri.etsi.org/ngsi-ld/Relationship";
pub const GEOPROPERTY: &str = "https://uri.etsi.org/ngsi-ld/GeoProperty";
pub const LANGUAGEPROPERTY: &str = "https://uri.etsi.org/ngsi-ld/LanguageProperty";
pub const VOCABPROPERTY: &str = "https://uri.etsi.org/ngsi-ld/VocabProperty";
pub const LISTPROPERTY: &str = "https://uri.etsi.org/ngsi-ld/ListProperty";
pub const LISTRELATIONSHIP: &str = "https://uri.etsi.org/ngsi-ld/ListRelationship";
pub const JSONPROPERTY: &str = "https://uri.etsi.org/ngsi-ld/JsonProperty";

pub const HAS_VALUE: &str = "https://uri.etsi.org/ngsi-ld/hasValue";
pub const HAS_OBJECT: &str = "https://uri.etsi.org/ngsi-ld/hasObject";
pub const HAS_LANGUAGE_MAP: &str = "https://uri.etsi.org/ngsi-ld/hasLanguageMap";
pub const HAS_VOCAB: &str = "https://uri.etsi.org/ngsi-ld/hasVocab";
pub const HAS_VALUE_LIST: &str = "https://uri.etsi.org/ngsi-ld/hasValueList";
pub const HAS_OBJECT_LIST: &str = "https://uri.etsi.org/ngsi-ld/hasObjectList";
pub const HAS_JSON: &str = "https://uri.etsi.org/ngsi-ld/hasJSON";
/// An attribute's datatype member `valueType` (clause 4.5.2; Tables 5.2.5-1, 5.2.7-1, 5.2.32-1,
/// 5.2.35-1, 5.2.36-1, 5.2.38-1), which the core @context coerces with `@vocab`.
pub const HAS_VALUE_TYPE: &str = "https://uri.etsi.org/ngsi-ld/hasValueType";

/// The member that holds an attribute's value, one per attribute type.
pub const ATTRIBUTE_VALUE_MEMBERS: [&str; 7] =
    [HAS_VALUE, HAS_OBJECT, HAS_LANGUAGE_MAP, HAS_VOCAB, HAS_VALUE_LIST, HAS_OBJECT_LIST, HAS_JSON];

pub const CREATED_AT: &str = "https://uri.etsi.org/ngsi-ld/createdAt";
pub const MODIFIED_AT: &str = "https://uri.etsi.org/ngsi-ld/modifiedAt";
pub const DELETED_AT: &str = "https://uri.etsi.org/ngsi-ld/deletedAt";
pub const INSTANCE_ID: &str = "https://uri.etsi.org/ngsi-ld/instanceId";
pub const OBSERVED_AT: &str = "https://uri.etsi.org/ngsi-ld/observedAt";
pub const DATASET_ID: &str = "https://uri.etsi.org/ngsi-ld/datasetId";
pub const DATETIME: &str = "https://uri.etsi.org/ngsi-ld/DateTime";
pub const LOCATION: &str = "https://uri.etsi.org/ngsi-ld/location";

/// NGSI-LD Null (clause 3.1): deletes in partial update and merge, BadRequestData elsewhere.
pub const NGSI_NULL: &str = "urn:ngsi-ld:null";
/// The scope member of an entity (clause 4.18).
pub const SCOPE: &str = "https://uri.etsi.org/ngsi-ld/scope";

/// Attribute types the broker accepts on input.
pub const ATTRIBUTE_TYPES: [&str; 8] = [
    PROPERTY,
    RELATIONSHIP,
    GEOPROPERTY,
    LANGUAGEPROPERTY,
    VOCABPROPERTY,
    LISTPROPERTY,
    LISTRELATIONSHIP,
    JSONPROPERTY,
];

/// Members of an attribute that the broker maintains itself.
pub fn is_system_member(iri: &str) -> bool {
    iri == CREATED_AT || iri == MODIFIED_AT || iri == DELETED_AT
}
