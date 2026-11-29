"""Comparison cases: identical NGSI-LD requests sent to Scorpio and to Antares Core.

Placeholders, filled in per broker by compare.py:
  {P}       unique per-run, per-case prefix (keeps cases isolated from each other)
  {SINK}    notification sink base URL as reachable *from that broker*
  {CTX}     URL of the synthetic test @context (compare/fixtures/test-context.jsonld) as
            reachable from that broker
  {TENANT}  per-run tenant name for cases that need an isolated tenant

A step marked `known=(category, explanation)` documents a difference we already understand. Clause
numbers refer to ETSI GS CIM 009 V1.9.1 (2025-07), the version whose core context both brokers use.
All data is synthetic; no real systems, people or organisations.
"""

CATEGORIES = {
    "spec": "the specification decides; the note cites the clause and names the side that deviates",
    "compat": "the specification leaves the choice open (or is ambiguous); the brokers chose differently",
    "resource": "an operational limit; Antares Core makes it configuration (docs/CONFIGURATION.md)",
    "defect": "a bug or unimplemented behaviour; the note names the side",
}

JSON = "application/json"
LD = "application/ld+json"
CORE = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld"
LINK_CTX = '<{CTX}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json"'


class Step:
    def __init__(self, method, path, body=None, ctype=JSON, headers=None, label=None, compare=True,
                 known=None, notifications=None, raw=None, capture=None, ready=None, timeout=None):
        self.method = method
        self.path = path
        self.body = body
        self.raw = raw  # raw string body (for invalid JSON tests)
        self.ctype = ctype
        self.headers = headers or {}
        self.label = label or f"{method} {path}"
        self.compare = compare
        self.known = known
        self.notifications = notifications  # (sink path suffix, expected count) -> compare received payloads
        # (NAME, function of the parsed response body): the value fills {NAME} in later steps, per broker
        self.capture = capture
        # WAIT steps: GET the path until ready(response) is true for both brokers, at most timeout s
        self.ready = ready
        self.timeout = timeout
        if known:
            assert known[0] in CATEGORIES, known


class Case:
    def __init__(self, name, area, steps):
        self.name = name
        self.area = area
        self.steps = steps


def notif(suffix, count, label=None, known=None):
    return Step("NOTIFY", suffix, label=label or f"notifications received at /{suffix}", notifications=(suffix, count),
                known=known)


def pages(path, label, known=None):
    """Follows rel=next pagination links to the end and compares the ids collected."""
    return Step("PAGES", path, label=label, known=known)


E = "/ngsi-ld/v1/entities"
OPS = "/ngsi-ld/v1/entityOperations"
SUBS = "/ngsi-ld/v1/subscriptions"

SCORPIO_EMPTY_BODY = ("defect", "Scorpio: Query Entities answers 200 with no body and no Content-Type when the page is "
                                "empty; the operation returns a (possibly empty) array of entities (clause 6.4.3.2)")
SCORPIO_PAGE_LINKS = ("spec", "Scorpio: pagination Link 'type' must equal the request's media type (6.3.10), Scorpio "
                              "sends application/ld+json; it also sends 'next' on the last full page, where only "
                              "'prev' is allowed (5.5.9.1), and keeps q unencoded in the link target (q=speed>102), "
                              "which is not a valid URI-reference (RFC 3986) as 6.3.10 requires")
SCORPIO_PAGE_TIES = ("defect", "Scorpio 6.0.2 orders local queries by createdAt only (QueryDAO: ' ORDER BY createdAt', "
                               "no tie-breaker); batch-created entities share millisecond timestamps, so limit/offset "
                               "pages can order ties differently and a traversal of an unchanged result set can repeat "
                               "one entity and silently skip another (5.5.9.1 only allows that when the result set "
                               "changes between pages). Intermittent: seen on a shared x86_64 VM, not on every run")
SCORPIO_OR_SCOPE = ("spec", "Scorpio: Query Entities returns entities matching the type selection AND the q query "
                            "(5.7.2.4); with a top-level OR (q=a|b) Scorpio 6.0.2 returns entities of other types that "
                            "match the second operand. With parentheses (q=(a|b)) it is correct")
SCORPIO_QUERY_LANGUAGE = ("spec", "Scorpio: clause 4.9 defines ranges (a==1..2) and patterns (a~=regex); Scorpio's "
                                  "Postgres jsonpath translation fails with 'syntax error ... of jsonpath input'")
TWO_CONTEXT_LINKS = ("spec", "Scorpio: answers with two rel=json-ld#context Link headers (user and core context); a "
                             "JSON-LD 1.1 processor must reject that with a 'multiple context link headers' error "
                             "(JSON-LD 1.1 API, LoadDocumentCallback). Antares Core sends only the user context")
NEGATIVE_PAGE = (
    "compat", "Table 6.3.10-1 allows only values greater or equal to 0 and names no error type; both answer 400, "
              "Antares Core with BadRequestData (as for limit=0 without count, clause 6.3.10), Scorpio with "
              "InvalidRequest")
SCORPIO_PARAM_405 = ("defect", "Scorpio: a non-numeric limit is answered with 405 MethodNotAllowed; a malformed "
                               "parameter is an InvalidRequest (400) per 6.3.2 / 5.5.2")
COMPACT_IDS = ("compat", "type/attribute ids in discovery responses: Scorpio returns compact IRIs "
                         "(ngsi-ld:default-context/...), Antares Core full IRIs; both expand to the same IRI")


def vehicle(n, speed, brand, lon=13.40, lat=52.52, extra=None):
    body = {
        "id": f"urn:ngsi-ld:{{P}}Vehicle:{n}",
        "type": "{P}Vehicle",
        "speed": {"type": "Property", "value": speed, "unitCode": "KMH", "observedAt": "2026-01-15T10:00:00Z"},
        "brandName": {"type": "Property", "value": brand},
        "isParked": {"type": "Relationship", "object": f"urn:ngsi-ld:{{P}}Garage:{n}"},
        "location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [lon, lat]}},
    }
    body.update(extra or {})
    return body


def cleanup(*ids, headers=None):
    return Step("POST", f"{OPS}/delete", body=list(ids), label="cleanup", compare=False, headers=headers)


CASES = [
    Case("create and retrieve a normalized entity", "entity-crud", [
        Step("POST", E, vehicle(1, 80, "Fjord")),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1?options=keyValues"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1?options=sysAttrs"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1?attrs=speed"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1", headers={"Accept": LD}, label="GET entity as application/ld+json"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1", headers={"Accept": None}, label="GET without an Accept header",
             known=("spec", "Scorpio: 'If the Accept header is not present, application/json shall be assumed' "
                            "(6.3.4); Scorpio answers 406")),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1", headers={"Accept": "text/csv"}, label="GET with unsupported Accept",
             known=("spec", "Scorpio: a 406 body 'shall contain the list of the available representations' (6.3.4); "
                            "Scorpio sends a ProblemDetails, Antares Core the list")),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1", headers={"Accept": "application/geo+json"},
             label="GET as application/geo+json",
             known=("defect", "Antares Core: GeoJSON representation (6.3.4, Retrieve/Query Entities) not implemented yet")),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1", label="GET after delete"),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Vehicle:1", label="DELETE again"),
    ]),
    Case("create errors", "entity-crud", [
        Step("POST", E, vehicle(2, 10, "Fjord")),
        Step("POST", E, vehicle(2, 10, "Fjord"), label="duplicate create"),
        Step("POST", E, {"type": "{P}Vehicle"}, label="missing id"),
        Step("POST", E, {"id": "not a uri", "type": "{P}Vehicle"}, label="id is not a URI"),
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Vehicle:3"}, label="missing type"),
        Step("POST", E, raw="{not json", label="invalid JSON"),
        Step("POST", E, raw="plain text", ctype="text/plain", label="unsupported Content-Type",
             known=("spec", "Scorpio: an unsupported Content-Type 'shall result in just a 415 HTTP status code "
                            "(without any payload body)' (6.3.4); Scorpio answers 400 InvalidRequest")),
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Vehicle:4", "type": "{P}Vehicle"}, ctype=LD,
             label="ld+json without @context"),
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Vehicle:5", "type": "{P}Vehicle",
                         "speed": {"type": "Property"}}, label="Property without value"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:404", label="GET unknown entity"),
        cleanup("urn:ngsi-ld:{P}Vehicle:2", "urn:ngsi-ld:{P}Vehicle:3", "urn:ngsi-ld:{P}Vehicle:5"),
    ]),
    Case("user @context via body and Link header", "json-ld", [
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Vehicle:6", "type": "Vehicle",
                         "speed": {"type": "Property", "value": 55},
                         "brandName": {"type": "Property", "value": "Kestrel"},
                         "@context": ["{CTX}", CORE]}, ctype=LD, label="create with @context in body (ld+json)"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:6", label="GET with core context only (full IRIs expected)"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:6", headers={"Link": LINK_CTX},
             label="GET with user context in Link header", known=TWO_CONTEXT_LINKS),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:6", headers={"Link": LINK_CTX, "Accept": LD},
             label="GET with user context, as application/ld+json"),
        Step("GET", f"{E}?id=urn:ngsi-ld:{{P}}Vehicle:6&type=Vehicle&q=speed%3E50&options=keyValues",
             headers={"Link": LINK_CTX}, label="query by user-context type and attribute", known=TWO_CONTEXT_LINKS),
        cleanup("urn:ngsi-ld:{P}Vehicle:6"),
    ]),
    Case("attribute operations", "attributes", [
        Step("POST", E, vehicle(7, 30, "Fjord")),
        Step("POST", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs", {"fuelLevel": {"type": "Property", "value": 0.7}},
             label="append new attribute"),
        Step("POST", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs?options=noOverwrite",
             {"fuelLevel": {"type": "Property", "value": 0.1}, "doors": {"type": "Property", "value": 5}},
             label="append with noOverwrite on an existing attribute",
             known=("spec", "Scorpio: with noOverwrite the existing instance is left untouched (5.6.3.4) and the "
                            "output must indicate that only some attributes were appended (5.6.3.5); Antares Core "
                            "answers 207 with notUpdated, Scorpio 204")),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs", {"speed": {"type": "Property", "value": 31}},
             label="update existing attribute"),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs",
             {"speed": {"type": "Property", "value": 32}, "ghost": {"type": "Property", "value": 1}},
             label="update with a non-existing attribute (5.6.2.4: appended)"),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs/speed", {"value": 33}, label="partial attribute update"),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs/nothere", {"value": 1},
             label="partial update of a missing attribute",
             known=("spec", "Scorpio: 'If the target Entity does not contain the target Attribute ... an error of "
                            "type ResourceNotFound shall be raised' (5.6.4.4); Scorpio answers 204 and creates it")),
        Step("PUT", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs/brandName", {"type": "Property", "value": "Osprey"},
             label="replace attribute, bare attribute body",
             known=("compat", "the spec is ambiguous: 5.6.19.3 says 'Attribute Fragment', Figure 6.7.3.3-1 shows an "
                              "Entity Fragment. Scorpio accepts only {\"brandName\": {...}}; Antares Core accepts both")),
        Step("PUT", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs/brandName", {"brandName": {"type": "Property", "value": "Heron"}},
             label="replace attribute, keyed body"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7?options=keyValues", label="state after attribute operations",
             known=("spec", "follows from the partial-update step above: Scorpio created 'nothere' (5.6.4.4)")),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs/fuelLevel", label="delete attribute"),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Vehicle:7/attrs/fuelLevel", label="delete attribute again"),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:404/attrs", {"speed": {"type": "Property", "value": 1}},
             label="update attributes of unknown entity"),
        cleanup("urn:ngsi-ld:{P}Vehicle:7"),
    ]),
    Case("merge and replace entity", "attributes", [
        Step("POST", E, vehicle(8, 40, "Fjord")),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:8", {"brandName": "urn:ngsi-ld:null"},
             label="merge with a bare (concise) NGSI-LD Null",
             known=("spec", "Scorpio: a concise Property is its value (4.5.2.3), and in a merge patch a bare "
                            "urn:ngsi-ld:null is the concise NGSI-LD Null that deletes the attribute (4.5.3.3, "
                            "4.5.18.3, 5.5.12); Antares Core deletes it (204), Scorpio answers 400")),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:8",
             {"speed": {"type": "Property", "value": 41},
              "brandName": {"type": "Property", "value": "urn:ngsi-ld:null"},
              "color": {"type": "Property", "value": "teal"}},
             label="merge: update, delete via NGSI-LD Null, add (5.6.17, 5.5.8)"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:8?options=keyValues", label="state after merge"),
        Step("PUT", f"{E}/urn:ngsi-ld:{{P}}Vehicle:8",
             {"id": "urn:ngsi-ld:{P}Vehicle:8", "type": "{P}Vehicle", "speed": {"type": "Property", "value": 1}},
             label="replace entity"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Vehicle:8?options=keyValues", label="state after replace"),
        cleanup("urn:ngsi-ld:{P}Vehicle:8"),
    ]),
    Case("value fidelity", "json-ld", [
        Step("POST", E, {
            "id": "urn:ngsi-ld:{P}Sample:1", "type": "{P}Sample",
            "list": {"type": "Property", "value": [1, 2, 3]},
            "single": {"type": "Property", "value": [7]},
            "structured": {"type": "Property", "value": {"street": "1 Example Way", "floor": 3}},
            "flag": {"type": "Property", "value": False},
            "text": {"type": "Property", "value": "Grüße, 世界"},
            "big": {"type": "Property", "value": 12345678901234},
            "decimal": {"type": "Property", "value": 0.125},
            "when": {"type": "Property", "value": {"@type": "DateTime", "@value": "2026-02-01T08:00:00Z"}},
            "label": {"type": "LanguageProperty", "languageMap": {"en": "Sample", "de": "Probe"}},
            "category": {"type": "VocabProperty", "vocab": "Sensor"},
            "settings": {"type": "JsonProperty", "json": {"mode": "auto", "levels": [1, 2]}},
            "sub": {"type": "Property", "value": 1, "accuracy": {"type": "Property", "value": 0.5}},
        }),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Sample:1"),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Sample:1?options=keyValues", known=(
            "spec", "Scorpio: in the simplified representation a LanguageProperty, VocabProperty and JsonProperty "
                    "keep their member, {\"languageMap\": ...}, {\"vocab\": ...}, {\"json\": ...} (4.5.4); Scorpio "
                    "returns the bare values")),
        cleanup("urn:ngsi-ld:{P}Sample:1"),
    ]),
    Case("multi-attributes with datasetId", "attributes", [
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Sensor:1", "type": "{P}Sensor",
                         "temperature": [
                             {"type": "Property", "value": 20, "datasetId": "urn:ngsi-ld:Dataset:a"},
                             {"type": "Property", "value": 21, "datasetId": "urn:ngsi-ld:Dataset:b"}]}),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Sensor:1"),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Sensor:1/attrs/temperature?datasetId=urn:ngsi-ld:Dataset:a",
             label="delete one instance by datasetId",
             known=("spec", "Scorpio: Delete Attribute takes an optional datasetId identifying the instance to delete "
                            "(5.6.5.3); Scorpio answers 404 for an instance it lists")),
        Step("GET", f"{E}/urn:ngsi-ld:{{P}}Sensor:1", label="after deleting one instance",
             known=("spec", "follows from the previous step (5.6.5.3)")),
        cleanup("urn:ngsi-ld:{P}Sensor:1"),
    ]),
    Case("queries", "query", [
        Step("POST", f"{OPS}/create", [vehicle(10, 80, "Fjord"), vehicle(11, 120, "Kestrel", 13.45, 52.50),
                                         vehicle(12, 20, "Fjord", 2.35, 48.85), vehicle(13, 95, "Osprey", 13.39, 52.52)],
             label="batch create four vehicles"),
        Step("GET", f"{E}?type={{P}}Vehicle&options=keyValues", label="by type"),
        Step("GET", f"{E}?id=urn:ngsi-ld:{{P}}Vehicle:10,urn:ngsi-ld:{{P}}Vehicle:12&type={{P}}Vehicle&options=keyValues",
             label="by id list"),
        Step("GET", f"{E}?idPattern=.*{{P}}Vehicle:1%5B13%5D&type={{P}}Vehicle&options=keyValues", label="by idPattern"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=speed%3E90&options=keyValues", label="q numeric >"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=speed%3D%3D70..100&options=keyValues", label="q range",
             known=SCORPIO_QUERY_LANGUAGE),
        Step("GET", f"{E}?type={{P}}Vehicle&q=brandName%3D%3D%22Fjord%22&options=keyValues", label="q string equality"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=brandName~%3D%5EK&options=keyValues", label="q pattern",
             known=SCORPIO_QUERY_LANGUAGE),
        Step("GET", f"{E}?type={{P}}Vehicle&q=speed%3E90%3BbrandName%3D%3D%22Osprey%22&options=keyValues", label="q AND"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=speed%3C30%7Cspeed%3E100&options=keyValues", label="q OR",
             known=SCORPIO_OR_SCOPE),
        Step("GET", f"{E}?type={{P}}Vehicle&q=(speed%3C30%7Cspeed%3E100)&options=keyValues", label="q OR in parentheses"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=isParked%3D%3D%22urn:ngsi-ld:{{P}}Garage:11%22&options=keyValues",
             label="q on relationship object"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=speed.observedAt%3E%3D2026-01-01T00:00:00Z&count=true&limit=0",
             label="q on observedAt (count only)", known=SCORPIO_EMPTY_BODY),
        Step("GET", f"{E}?type={{P}}Vehicle&attrs=speed&options=keyValues", label="attrs projection"),
        Step("GET", f"{E}?type={{P}}Vehicle&q=speed%3E%3E1", label="invalid q", known=(
            "spec", "Scorpio: a query that is not syntactically valid is BadRequestData (5.7.2.4); Scorpio answers "
                    "InvalidRequest")),
        Step("GET", f"{E}?q=speed%3E1000000", label="q only, no type (nothing matches)"),
        Step("GET", E, label="no restriction",
             known=("spec", "Scorpio: a too wide query shall raise BadRequestData (5.7.2.4); Scorpio answers "
                            "InvalidRequest. Both answer 400")),
        Step("POST", f"{OPS}/query?options=keyValues",
             {"type": "Query", "entities": [{"type": "{P}Vehicle"}], "q": "speed>90"}, label="POST query"),
        cleanup(*[f"urn:ngsi-ld:{{P}}Vehicle:{n}" for n in (10, 11, 12, 13)]),
    ]),
    Case("q OR stays within the type selection", "query", [
        Step("POST", f"{OPS}/create", [
            {"id": "urn:ngsi-ld:{P}Car:1", "type": "{P}Car", "speed": {"type": "Property", "value": 10}},
            {"id": "urn:ngsi-ld:{P}Car:2", "type": "{P}Car", "speed": {"type": "Property", "value": 50}},
            {"id": "urn:ngsi-ld:{P}Truck:1", "type": "{P}Truck", "speed": {"type": "Property", "value": 200}}],
             label="two cars and a truck"),
        Step("GET", f"{E}?type={{P}}Car&q=speed%3C30%7Cspeed%3E100&options=keyValues",
             label="type=Car, q=speed<30|speed>100 (only Car:1 matches)", known=SCORPIO_OR_SCOPE),
        Step("GET", f"{E}?type={{P}}Car&q=(speed%3C30%7Cspeed%3E100)&options=keyValues",
             label="same with parentheses"),
        Step("GET", f"{E}?type={{P}}Car&q=speed%3E100%7Cspeed%3C30&count=true&limit=0",
             label="operands swapped, count only", known=SCORPIO_OR_SCOPE),
        cleanup("urn:ngsi-ld:{P}Car:1", "urn:ngsi-ld:{P}Car:2", "urn:ngsi-ld:{P}Truck:1"),
    ]),
    Case("pagination and limits", "pagination", [
        Step("POST", f"{OPS}/create", [vehicle(n, n, "Fjord") for n in range(100, 107)], label="batch create seven vehicles"),
        Step("GET", f"{E}?type={{P}}Vehicle&count=true&limit=3&options=keyValues", label="first page of three",
             known=SCORPIO_PAGE_LINKS),
        Step("GET", f"{E}?type={{P}}Vehicle&count=true&limit=3&offset=3&options=keyValues", label="middle page",
             known=SCORPIO_PAGE_LINKS),
        Step("GET", f"{E}?type={{P}}Vehicle&count=true&limit=3&offset=6&options=keyValues", label="last page",
             known=SCORPIO_PAGE_LINKS),
        pages(f"{E}?type={{P}}Vehicle&limit=2&options=keyValues", "follow next links to the end (limit 2)",
              known=SCORPIO_PAGE_TIES),
        pages(f"{E}?type={{P}}Vehicle&q=speed%3E102&limit=2&options=keyValues",
              "follow next links with a q filter (filter kept on every page)", known=SCORPIO_PAGE_LINKS),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=0&count=true", label="limit=0 with count", known=SCORPIO_EMPTY_BODY),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=0", label="limit=0 without count",
             known=("spec", "Scorpio: 'The value 0 is only allowed in combination with the count URI parameter' "
                            "(Table 6.3.10-1); Antares Core answers 400, Scorpio 200")),
        Step("GET", f"{E}?type={{P}}Vehicle&offset=50&options=keyValues", label="offset beyond the result set",
             known=("compat", "Table 6.3.10-2 says an offset past the end 'should be assumed equal to the size of the "
                              "result set'; both return an empty page and differ only in body (see limit=0)")),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=1000&count=true&options=keyValues", label="limit at the default maximum (1000)"),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=1001", label="limit one above the default maximum"),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=abc", label="malformed limit", known=SCORPIO_PARAM_405),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=-1", label="negative limit", known=NEGATIVE_PAGE),
        Step("GET", f"{E}?type={{P}}Vehicle&limit=99999999999999999999999", label="overflowing limit",
             known=SCORPIO_PARAM_405),
        Step("GET", f"{E}?type={{P}}Vehicle&offset=-3", label="negative offset", known=NEGATIVE_PAGE),
        cleanup(*[f"urn:ngsi-ld:{{P}}Vehicle:{n}" for n in range(100, 107)]),
    ]),
    Case("geo-queries", "query", [
        Step("POST", f"{OPS}/create", [vehicle(20, 1, "Fjord", 13.4050, 52.5200), vehicle(21, 1, "Fjord", 13.4500, 52.5200),
                                         vehicle(22, 1, "Fjord", 2.3522, 48.8566)], label="batch create three located vehicles"),
        Step("GET", f"{E}?type={{P}}Vehicle&georel=near%3BmaxDistance%3D%3D2000&geometry=Point&coordinates=%5B13.4060,52.5205%5D&options=keyValues",
             label="near maxDistance 2 km"),
        Step("GET", f"{E}?type={{P}}Vehicle&georel=near%3BminDistance%3D%3D100000&geometry=Point&coordinates=%5B13.4060,52.5205%5D&options=keyValues",
             label="near minDistance 100 km"),
        Step("GET", f"{E}?type={{P}}Vehicle&georel=within&geometry=Polygon&coordinates=%5B%5B%5B13.0,52.0%5D,%5B14.0,52.0%5D,%5B14.0,53.0%5D,%5B13.0,53.0%5D,%5B13.0,52.0%5D%5D%5D&options=keyValues",
             label="within polygon"),
        Step("GET", f"{E}?type={{P}}Vehicle&georel=intersects&geometry=Polygon&coordinates=%5B%5B%5B2.0,48.0%5D,%5B3.0,48.0%5D,%5B3.0,49.0%5D,%5B2.0,49.0%5D,%5B2.0,48.0%5D%5D%5D&options=keyValues",
             label="intersects polygon"),
        Step("GET", f"{E}?type={{P}}Vehicle&georel=near%3BmaxDistance%3D%3D2000&geometry=Point", label="geo query missing coordinates"),
        Step("POST", f"{OPS}/query?options=keyValues",
             {"type": "Query", "entities": [{"type": "{P}Vehicle"}],
              "geoQ": {"geometry": "Point", "coordinates": [13.4060, 52.5205], "georel": "near;maxDistance==2000"}},
             label="POST query with geoQ"),
        cleanup(*[f"urn:ngsi-ld:{{P}}Vehicle:{n}" for n in (20, 21, 22)]),
    ]),
    Case("batch operations", "batch", [
        Step("POST", f"{OPS}/create", [vehicle(30, 1, "Fjord"), vehicle(31, 2, "Fjord")], label="batch create, all new"),
        Step("POST", f"{OPS}/create", [vehicle(30, 1, "Fjord"), vehicle(32, 3, "Fjord"), {"type": "{P}Vehicle"}],
             label="batch create, mixed results"),
        Step("POST", f"{OPS}/upsert", [vehicle(30, 9, "Kestrel"), vehicle(33, 4, "Fjord")],
             label="batch upsert, one new"),
        Step("POST", f"{OPS}/upsert", [vehicle(30, 10, "Kestrel")], label="batch upsert, existing only"),
        Step("POST", f"{OPS}/upsert?options=update",
             [{"id": "urn:ngsi-ld:{P}Vehicle:31", "type": "{P}Vehicle", "fuelLevel": {"type": "Property", "value": 0.3}}],
             label="batch upsert with options=update"),
        Step("GET", f"{E}?type={{P}}Vehicle&options=keyValues&attrs=speed,brandName,fuelLevel", label="state after upserts"),
        Step("POST", f"{OPS}/update",
             [{"id": "urn:ngsi-ld:{P}Vehicle:31", "type": "{P}Vehicle", "speed": {"type": "Property", "value": 77}}],
             label="batch update"),
        Step("POST", f"{OPS}/update",
             [{"id": "urn:ngsi-ld:{P}Vehicle:404", "type": "{P}Vehicle", "speed": {"type": "Property", "value": 77}}],
             label="batch update of unknown entity",
             known=("spec", "Scorpio: batch update applies Update Attributes per entity (5.6.9.4), which raises "
                            "ResourceNotFound for an unknown entity (5.6.2.4); Scorpio reports InvalidRequest/400 "
                            "and omits the (empty) success array")),
        Step("POST", f"{OPS}/delete", ["urn:ngsi-ld:{P}Vehicle:30", "urn:ngsi-ld:{P}Vehicle:404"],
             label="batch delete, mixed results"),
        Step("POST", f"{OPS}/delete", ["urn:ngsi-ld:{P}Vehicle:31", "urn:ngsi-ld:{P}Vehicle:32", "urn:ngsi-ld:{P}Vehicle:33"],
             label="batch delete, all present"),
    ]),
    Case("subscription lifecycle", "subscriptions", [
        Step("POST", SUBS, {"id": "urn:ngsi-ld:Subscription:{P}1", "type": "Subscription",
                            "entities": [{"type": "{P}Vehicle"}], "watchedAttributes": ["speed"], "q": "speed>50",
                            "notification": {"attributes": ["speed"], "format": "normalized",
                                             "endpoint": {"uri": "{SINK}/{P}-sub1", "accept": JSON}}},
             label="create subscription"),
        Step("POST", SUBS, {"id": "urn:ngsi-ld:Subscription:{P}1", "type": "Subscription",
                            "entities": [{"type": "{P}Vehicle"}],
                            "notification": {"endpoint": {"uri": "{SINK}/{P}-sub1"}}}, label="duplicate subscription"),
        Step("POST", SUBS, {"type": "Subscription", "entities": [{"type": "{P}Vehicle"}]}, label="subscription without notification"),
        Step("GET", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}1", label="retrieve subscription",
             known=("spec", "Scorpio: notification.attributes is String[] (5.2.14) but Scorpio returns a bare string "
                            "for one attribute. Also differs (compat): Scorpio's jsonldContext points to its own served "
                            "copy of the core context, Antares Core's to the core context URL")),
        Step("PATCH", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}1", {"q": "speed>60"}, label="update subscription"),
        Step("GET", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}404", label="retrieve unknown subscription"),
        Step("DELETE", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}1", label="delete subscription"),
        Step("DELETE", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}1", label="delete subscription again"),
    ]),
    Case("notifications", "subscriptions", [
        Step("POST", SUBS, {"id": "urn:ngsi-ld:Subscription:{P}n1", "type": "Subscription",
                            "entities": [{"type": "{P}Vehicle"}], "watchedAttributes": ["speed"], "q": "speed>50",
                            "notification": {"attributes": ["speed"], "format": "normalized",
                                             "endpoint": {"uri": "{SINK}/{P}-normalized", "accept": JSON}}},
             label="subscribe (normalized, q speed>50, watched speed)"),
        Step("POST", SUBS, {"id": "urn:ngsi-ld:Subscription:{P}n2", "type": "Subscription",
                            "entities": [{"type": "{P}Vehicle"}],
                            "notification": {"format": "keyValues",
                                             "endpoint": {"uri": "{SINK}/{P}-keyvalues", "accept": JSON}}},
             label="subscribe (keyValues, every change)"),
        Step("POST", E, vehicle(40, 30, "Fjord"), label="create entity (speed 30)"),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:40/attrs", {"speed": {"type": "Property", "value": 70}},
             label="update speed to 70 (matches q)"),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:40/attrs", {"brandName": {"type": "Property", "value": "Kestrel"}},
             label="update brandName (not watched by n1)"),
        notif("{P}-normalized", 1, label="normalized notifications (expect 1: the speed update)"),
        notif("{P}-keyvalues", 3, label="keyValues notifications (expect 3: create + 2 updates)",
              known=("spec", "Scorpio: notification.attributes 'If undefined it will mean all Attributes' (5.2.14); "
                             "Scorpio's entity-creation notification for this subscription carries only 'speed', the "
                             "attribute list of the other subscription on the same entity type")),
        Step("DELETE", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}n1", compare=False, label="cleanup"),
        Step("DELETE", f"{SUBS}/urn:ngsi-ld:Subscription:{{P}}n2", compare=False, label="cleanup"),
        cleanup("urn:ngsi-ld:{P}Vehicle:40"),
    ]),
    Case("type and attribute discovery (isolated tenant)", "discovery", [
        Step("POST", f"{OPS}/create", [vehicle(50, 1, "Fjord"),
                                         {"id": "urn:ngsi-ld:{P}Garage:1", "type": "{P}Garage",
                                          "capacity": {"type": "Property", "value": 12}}],
             headers={"NGSILD-Tenant": "{TENANT}"}, label="create in tenant"),
        Step("GET", "/ngsi-ld/v1/types", headers={"NGSILD-Tenant": "{TENANT}"}, label="list types"),
        Step("GET", "/ngsi-ld/v1/types?details=true", headers={"NGSILD-Tenant": "{TENANT}"}, label="types with details",
             known=COMPACT_IDS),
        Step("GET", "/ngsi-ld/v1/types/{P}Vehicle", headers={"NGSILD-Tenant": "{TENANT}"}, label="type info",
             known=COMPACT_IDS),
        Step("GET", "/ngsi-ld/v1/attributes", headers={"NGSILD-Tenant": "{TENANT}"}, label="list attributes"),
        Step("GET", "/ngsi-ld/v1/attributes/speed", headers={"NGSILD-Tenant": "{TENANT}"}, label="attribute info",
             known=COMPACT_IDS),
        Step("GET", f"{E}?type={{P}}Vehicle&options=keyValues", label="default tenant does not see tenant data"),
        cleanup("urn:ngsi-ld:{P}Vehicle:50", "urn:ngsi-ld:{P}Garage:1", headers={"NGSILD-Tenant": "{TENANT}"}),
    ]),
    Case("not implemented in Antares Core", "gaps", [
        Step("POST", E, vehicle(60, 1, "Fjord")),
        Step("GET", "/ngsi-ld/v1/csourceRegistrations?type={P}Vehicle", label="context source registrations",
             known=("defect", "Antares Core: context source registration and distributed operations (5.9, 5.10, 5.12) "
                              "not implemented")),
        Step("GET", f"{E}?type={{P}}Vehicle&pick=id,speed&options=keyValues", label="pick projection",
             known=("defect", "Antares Core: pick/omit (4.21) not implemented; answers 422 OperationNotSupported (5.5.6) instead of ignoring them")),
        Step("GET", f"{E}?type={{P}}Vehicle&orderBy=speed&options=keyValues", label="orderBy",
             known=("defect", "Antares Core: orderBy (4.23, 'shall be supported') not implemented; answers 422 OperationNotSupported")),
        Step("GET", f"{E}?type={{P}}Vehicle&scopeQ=/Nowhere&options=keyValues", label="scopeQ",
             known=("defect", "Antares Core: scopes and scopeQ (4.18, 4.19) not implemented; answers 422 OperationNotSupported")),
        cleanup("urn:ngsi-ld:{P}Vehicle:60"),
    ]),
]

T = "/ngsi-ld/v1/temporal/entities"
T0, T1, T2 = "2026-03-01T10:00:00Z", "2026-03-01T10:05:00Z", "2026-03-01T10:10:00Z"


def reading(value, at, unit=None):
    out = {"type": "Property", "value": value, "observedAt": at}
    if unit:
        out["unitCode"] = unit
    return out


def settle(path, ready, timeout=30):
    """Scorpio records the temporal evolution of core API writes asynchronously (it buffers them and
    flushes every scorpio.history.syncchecktime ms, 5000 by default, later under load); Antares Core
    records in the same transaction. The harness polls the temporal entity until the write is
    visible, so the comparison is of contents rather than of timing. The time each broker took is
    printed; a broker that is not ready at the timeout is compared as it is."""
    return Step("WAIT", path, compare=False, ready=ready, timeout=timeout, label=f"wait for {path}")


def instances(attr, count):
    """Ready when the attribute has at least count instances."""
    def ready(resp):
        if resp["status"] != 200 or not isinstance(resp["body"], dict):
            return False
        value = resp["body"].get(attr)
        return len(value if isinstance(value, list) else [value] if value else []) >= count
    return ready


def marked_deleted(resp):
    """Ready when the temporal entity carries deletedAt (compacted or not)."""
    return resp["status"] == 200 and isinstance(resp["body"], dict) and any(
        key.endswith("deletedAt") for key in resp["body"])


def recorded(resp):
    return resp["status"] == 200


def fence(name):
    """Waits until a throwaway core API write shows in each broker's temporal API. Scorpio writes
    its buffered history in batches, and a batch that fails is lost as a whole (see
    SCORPIO_MERGE_HISTORY); the fence keeps a failure caused by an earlier case from taking
    this case's writes with it."""
    fence_id = f"urn:ngsi-ld:{{P}}Fence:{name}"
    return [Step("POST", E, {"id": fence_id, "type": "{P}Fence", "marker": {"type": "Property", "value": 1}},
                 compare=False, label="fence write"),
            settle(f"{T}/{fence_id}", recorded)]


def first_instance(attr):
    def pick(body):
        value = body[attr]
        return (value[0] if isinstance(value, list) else value)["instanceId"]
    return pick


SCORPIO_TIMEREL_BOUNDS = ("spec", "Scorpio: clause 4.11 makes timeAt inclusive for after and between and endTimeAt "
                                  "exclusive; Scorpio excludes timeAt for after (404, no instance left) and includes "
                                  "endTimeAt for between")
SCORPIO_MERGE_HISTORY = (
    "defect", "Scorpio: after a merge (PATCH /entities/{id}, 5.6.17) that updates an existing attribute, the "
              "temporal evolution of every write in the same history batch is missing (404), including writes "
              "to unrelated entities; later batches are recorded. A merge that only deletes with NGSI-LD Null, "
              "and an update through PATCH /entities/{id}/attrs, are recorded. Observed with 6.0.2 on host A, "
              "with no log entry; the cause in Scorpio was not traced. Antares Core records the update and a "
              "deletion instance (4.5.7, 4.5.8)")
SCORPIO_SINGLE_INSTANCE = (
    "spec", "Scorpio: in the normalized temporal representation an attribute holds an array of instances "
            "(4.5.7, 4.5.8), also when there is one; Scorpio returns one instance as an object. The ETSI suite "
            "expects the array (015_01_01, 020_04_*, 021_18_01), which Scorpio fails")
SCORPIO_NOT_FOUND_204 = ("spec", "Scorpio: an unknown attribute or instanceId shall raise ResourceNotFound "
                                 "(5.6.13.4, 5.6.14.4, 5.6.15.4); Scorpio answers 204")

TEMPORAL_CASES = [
    Case("temporal evolution recorded from the core API", "temporal", [
        *fence("core"),
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Vehicle:70", "type": "{P}Vehicle",
                         "speed": reading(40, T0), "brandName": {"type": "Property", "value": "Fjord"}}),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:70/attrs", {"speed": reading(55, T1)}),
        settle(f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed", instances("speed", 2)),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70", label="temporal retrieve after create and update",
             known=SCORPIO_SINGLE_INSTANCE),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?options=temporalValues&attrs=speed",
             label="simplified temporal representation"),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed&lastN=1", label="lastN=1",
             known=SCORPIO_SINGLE_INSTANCE),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed&timerel=after&timeAt={T1}",
             label="timerel=after includes timeAt", known=SCORPIO_TIMEREL_BOUNDS),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed&timerel=before&timeAt={T1}",
             label="timerel=before excludes timeAt", known=SCORPIO_SINGLE_INSTANCE),
        Step("GET", f"{T}?type={{P}}Vehicle&timerel=between&timeAt={T0}&endTimeAt={T2}&attrs=speed"
                    f"&options=temporalValues", label="query temporal, between"),
        Step("GET", f"{T}?type={{P}}Vehicle", label="query temporal without timerel",
             known=("spec", "Scorpio: Query Temporal Evolution without a temporal query shall raise "
                            "BadRequestData (5.7.4.4); Scorpio answers 200")),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Vehicle:70/attrs/brandName", label="delete attribute (core API)"),
        # Scorpio's history does not show the deletion, so nothing to poll for; a later write that is
        # visible shows that the batch holding the deletion has been written
        *fence("after-attribute-delete"),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=brandName", label="temporal retrieve after attribute delete",
             known=("spec", "Scorpio: a deleted attribute is recorded as an instance whose value is urn:ngsi-ld:null "
                            "(4.5.7, 4.5.8); Scorpio's history omits the deletion")),
        Step("DELETE", f"{E}/urn:ngsi-ld:{{P}}Vehicle:70", label="delete entity (core API)"),
        settle(f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed&options=sysAttrs", marked_deleted),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed", label="temporal retrieve after entity delete",
             known=("defect", "Scorpio: adds an uncompacted 'ngsi-ld:deletedAt' member without options=sysAttrs "
                              "(6.3.11 includes deletedAt only with sysAttrs)")),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70?attrs=speed&options=sysAttrs",
             label="deleted entity: deletedAt with sysAttrs"),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Vehicle:70", compare=False),
    ]),
    Case("temporal evolution after a merge", "temporal", [
        *fence("merge"),
        Step("POST", E, {"id": "urn:ngsi-ld:{P}Vehicle:71", "type": "{P}Vehicle",
                         "speed": reading(40, T0), "brandName": {"type": "Property", "value": "Fjord"}}),
        Step("PATCH", f"{E}/urn:ngsi-ld:{{P}}Vehicle:71",
             {"speed": reading(41, T1), "brandName": {"type": "Property", "value": "urn:ngsi-ld:null"}},
             label="merge: update speed, delete brandName with NGSI-LD Null"),
        settle(f"{T}/urn:ngsi-ld:{{P}}Vehicle:71?attrs=speed", instances("speed", 2), timeout=20),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Vehicle:71", label="temporal evolution after the merge",
             known=SCORPIO_MERGE_HISTORY),
        cleanup("urn:ngsi-ld:{P}Vehicle:71"),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Vehicle:71", compare=False),
    ]),
    Case("temporal provision API", "temporal", [
        Step("POST", T, {"id": "urn:ngsi-ld:{P}Sensor:1", "type": "{P}Sensor",
                         "temperature": [reading(20.5, T0, "CEL"), reading(21.0, T1, "CEL"), reading(21.5, T2, "CEL")]},
             label="create temporal evolution"),
        Step("POST", T, {"id": "urn:ngsi-ld:{P}Sensor:1", "type": "{P}Sensor",
                         "temperature": [reading(22.0, "2026-03-01T10:15:00Z", "CEL")]},
             label="upsert adds instances"),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Sensor:1", label="retrieve all instances"),
        Step("POST", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs", {"humidity": reading(40, T0)},
             label="add attributes (one instance)"),
        Step("POST", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs", {"humidity": reading(42, T1)},
             label="add attributes (another instance)"),
        Step("POST", f"{T}/urn:ngsi-ld:{{P}}Sensor:404/attrs", {"humidity": [reading(40, T0)]},
             label="add attributes to an unknown evolution"),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Sensor:1?timerel=between&timeAt={T1}&endTimeAt={T2}",
             label="between includes timeAt, excludes endTimeAt", known=SCORPIO_TIMEREL_BOUNDS),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Sensor:1?attrs=temperature&timerel=before&timeAt={T1}",
             label="earliest temperature instance",
             known=SCORPIO_SINGLE_INSTANCE, capture=("IID", first_instance("temperature"))),
        Step("PATCH", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs/temperature/{{IID}}",
             {"temperature": reading(19.0, T0, "CEL")}, label="modify an instance"),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Sensor:1?attrs=temperature&timerel=before&timeAt={T1}",
             label="modified instance", known=SCORPIO_SINGLE_INSTANCE),
        Step("PATCH", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs/temperature/urn:ngsi-ld:{{P}}none",
             {"temperature": reading(19.0, T0)}, label="modify an unknown instance", known=SCORPIO_NOT_FOUND_204),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs/temperature/{{IID}}", label="delete an instance"),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs/temperature/{{IID}}", label="delete it again",
             known=SCORPIO_NOT_FOUND_204),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs/humidity", label="delete an attribute"),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:1/attrs/pressure", label="delete an unknown attribute",
             known=SCORPIO_NOT_FOUND_204),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Sensor:1?options=temporalValues", label="what is left"),
        Step("GET", f"{T}?type={{P}}Sensor&timerel=after&timeAt={T0}&count=true&options=temporalValues",
             label="query temporal with count",
             known=("defect", "Scorpio: count=true on Query Temporal Evolution answers 500 InternalError "
                              "(ClassCastException)")),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:1", label="delete the temporal evolution"),
        Step("GET", f"{T}/urn:ngsi-ld:{{P}}Sensor:1", label="retrieve after delete"),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:1", label="delete it again"),
        Step("POST", T, {"id": "urn:ngsi-ld:{P}Sensor:2", "type": "{P}Sensor", "temperature": [reading(1, T0)]},
             compare=False),
        Step("POST", f"{T}/urn:ngsi-ld:{{P}}Sensor:2/attrs", {"humidity": [reading(40, T0), reading(42, T1)]},
             label="add two instances of one attribute at once",
             known=("spec", "Scorpio: Add Attributes to Temporal Evolution takes the new instance(s) in an array "
                            "(5.6.12.3); Scorpio rejects two default instances with 400, although it accepts them "
                            "on create")),
        Step("DELETE", f"{T}/urn:ngsi-ld:{{P}}Sensor:2", compare=False),
    ]),
]


def _relative_days():
    """Day offsets from the wall clock at import time: entry happens during the run (now), so the
    observation time and the query windows are placed relative to it."""
    import datetime
    now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    at = lambda days: (now + datetime.timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")  # noqa: E731
    return at


_AT = _relative_days()
OBSERVED = _AT(-5)
OBS = "urn:ngsi-ld:{P}Observation:bp-1"


def window(prop, start_days, end_days, entity=OBS):
    return (f"{T}/{entity}?attrs=systolicPressure&timeproperty={prop}&timerel=between"
            f"&timeAt={_AT(start_days)}&endTimeAt={_AT(end_days)}")


LATE = _AT(-3)
RECENT = _AT(-1 / 24)
BP = "urn:ngsi-ld:{P}Observation:bp-2"
BP_SUB = "urn:ngsi-ld:Subscription:{P}bp"


def systolic(value, at):
    return {"systolicPressure": {"type": "Property", "value": value, "unitCode": "HN", "observedAt": at}}


OBSERVATION_CASES = [
    # Observation-vs-entry verification, synthetic healthcare data: a systolic blood pressure observed
    # five days ago is entered now. Each Temporal Property (clause 4.11, timeproperty) is queried
    # explicitly, around the observation and around the entry. This checks that observation time and
    # entry time are kept apart; it is not an as-of reconstruction.
    Case("observation-vs-entry verification", "temporal", [
        *fence("observation"),
        Step("POST", E, {"id": OBS, "type": "{P}Observation",
                         "systolicPressure": {"type": "Property", "value": 142, "unitCode": "HN",
                                              "observedAt": OBSERVED}},
             label="enter an observation made five days ago"),
        settle(f"{T}/{OBS}?attrs=systolicPressure", instances("systolicPressure", 1)),
        Step("GET", window("observedAt", -6, -4), label="observedAt around the observation: found",
             known=SCORPIO_SINGLE_INSTANCE),
        Step("GET", window("observedAt", -1, 1), label="observedAt around the entry: not found"),
        Step("GET", window("createdAt", -1, 1), label="createdAt around the entry: found",
             known=SCORPIO_SINGLE_INSTANCE),
        Step("GET", window("createdAt", -6, -4), label="createdAt around the observation: not found"),
        Step("GET", window("modifiedAt", -1, 1), label="modifiedAt around the entry: found",
             known=SCORPIO_SINGLE_INSTANCE),
        cleanup(OBS),
        Step("DELETE", f"{T}/{OBS}", compare=False),
    ]),
    # One synthetic clinical workflow end to end, with a subscriber watching it. A systolic blood
    # pressure taken at a home visit three days ago is entered only now (late entry); a new reading
    # taken an hour ago follows; that reading is then corrected (a transcription error: same
    # observation time, new value). The subscriber is notified of each write. The history, queried
    # by observation time, holds the late reading where it was observed and both the erroneous and
    # the corrected reading at the same observation time; queried by entry time, it holds all three
    # at entry. What this does not do is an as-of reconstruction ("what was known at time X"): the
    # temporal API answers by observation or entry time, and neither replays past states of
    # knowledge (docs/STORAGE.md, "Each recorded instance").
    Case("synthetic healthcare workflow: late entry, correction, history, notification", "temporal", [
        *fence("workflow"),
        Step("POST", SUBS, {"id": BP_SUB, "type": "Subscription", "entities": [{"type": "{P}Observation"}],
                            "watchedAttributes": ["systolicPressure"],
                            "notification": {"attributes": ["systolicPressure"], "format": "normalized",
                                             "endpoint": {"uri": "{SINK}/{P}-bp", "accept": JSON}}},
             label="subscribe to systolic pressure"),
        Step("POST", E, {"id": BP, "type": "{P}Observation", **systolic(150, LATE)},
             label="late entry: a reading taken three days ago, entered now"),
        Step("PATCH", f"{E}/{BP}/attrs", systolic(138, RECENT), label="new observation: a reading taken an hour ago"),
        Step("PATCH", f"{E}/{BP}/attrs", systolic(128, RECENT),
             label="correction: the same observation time, the corrected value"),
        notif("{P}-bp", 3, label="notifications (expect 3: the late entry, the new reading, the correction)"),
        Step("GET", f"{E}/{BP}", label="current state: the corrected reading"),
        settle(f"{T}/{BP}?attrs=systolicPressure", instances("systolicPressure", 3)),
        Step("GET", window("observedAt", -4, -2, BP), label="history by observation time, three days ago: the late entry",
             known=SCORPIO_SINGLE_INSTANCE),
        Step("GET", window("observedAt", -0.5, 0.5, BP),
             label="history by observation time, today: the erroneous and the corrected reading"),
        Step("GET", window("createdAt", -0.5, 0.5, BP), label="history by entry time, today: all three readings"),
        Step("GET", window("createdAt", -4, -2, BP), label="history by entry time, three days ago: nothing"),
        Step("DELETE", f"{SUBS}/{BP_SUB}", compare=False, label="cleanup"),
        cleanup(BP),
        Step("DELETE", f"{T}/{BP}", compare=False),
    ]),
]

CASES += TEMPORAL_CASES + OBSERVATION_CASES
