# Write atomicity: what establishes it today, and a proposed contract

This is a source review of commit 7fde091, made by reading code. Nothing in it was reproduced: no
fault was injected, and no write that fails after storing something was constructed. Each gap
below is an inference from the code, and says so. No runtime code changed. The proposal at the end
is for review.

## Mechanisms

**One writer, one shared transaction.** The SQLite store has one writer connection
(`src/store/sqlite/mod.rs`, `Writer`). The first write after a commit opens `BEGIN IMMEDIATE`
(`Writer::begin`, line 187), and the transaction stays open until something calls
`EntityStore::commit`. The open transaction is the writer's, not a request's. Every write from any
request, and from the notifier, joins it.

**Commit after every mutating request, whatever its status.** `commit_writes`
(`src/http/mod.rs`:171) runs `store.commit()` after each non-GET, non-HEAD, non-OPTIONS request,
including requests answered with an error. `Writer::commit` (line 326) returns Ok when no
transaction is open. If `flush_census` or `COMMIT` fails, it executes `ROLLBACK`, clears the
`names` and `census` caches, and returns the error, which the middleware turns into a 500. There is
no other ROLLBACK on the write path. The notifier commits its own delivery bookkeeping
(`src/subs.rs`:767 to 773).

**The write gate serializes operations, not requests.** `state.write_gate` is held around each
read-modify-write in `service.rs`, and around the subscription, registration, context, and
temporal-API writes. It is released before the response is built. The commit in `commit_writes`
does not take it.

**Pure operations before any store call.** `ops::*` compute the new entity in memory. Validation
(`reject_nulls`, `validate_attributes`, a missing target instance, an unknown entity) fails before
any `put`. Only after that does a service function call the store, in a fixed order: `put` or
`insert_new` or `remove`, then the temporal `add_instances` and `mark_deleted`.

**The memory store has no transactions.** `put` and `remove` change memory and append a log line
at once. `commit` only syncs the log (`src/store/memory.rs`:191).

## By operation

"Rejected before writing" means nothing reaches the store, and that is what makes a rejected
request leave no trace today. "After a store write" names the later calls whose failure, if it
happened, would not undo the earlier ones.

| Operation | Store calls, in order | Rejected before writing | After a store write |
|---|---|---|---|
| Create Entity (5.6.1), `service::create` | `insert_new`, `add_instances` | nulls, validation; AlreadyExists inside `put_inner`, after `begin` and name interning, before any entity row | `add_instances` failing leaves the entity row, which the middleware commits |
| Update, Append, Merge, Replace Entity, Partial Attribute Update, Replace Attribute (5.6.2 to 5.6.4, 5.6.17 to 5.6.19), `service::modify` | `get_for_write`, `put`, `add_instances` | missing entity; the `ops` function's error (missing instance, type change) | as above, for `put` |
| Delete Attribute (5.6.5) | `put`, `add_instances` | missing entity or attribute | as above |
| Delete Entity (5.6.6) | `remove`, `add_instances` (Scope end), `mark_deleted` | missing entity | `remove` stays if a later call fails |
| Purge Entities (5.6.21) | per entity, Delete or reduce as above | the query | on a non-404 error it returns `Err` after earlier entities were changed. Those changes are committed, and the client sees only an error. |
| Batch create, upsert, update, merge, delete (5.6.7 to 5.6.10, 5.6.17) | per element, the single-entity operation | per element, validation (listed first in `errors`) | per element as above. Separately, batch update with `noOverwrite` reports an element whose instances were partly written as an error (`batch.rs`:155 to 161), and its written part is committed. |
| Subscriptions, Context Source registrations and subscriptions | `sub_put` or `sub_remove` | validation | `sub_put` updates the in-memory mirror before the commit |
| `/jsonldContexts` add and delete | `context_put` or `context_remove`, then `ld.loader().store` | validation | the loader's memory is updated before the commit |
| Temporal create and append (5.6.11, 5.6.12) | `add_instances` (one call, under the writer lock) | `validate_times`; a missing evolution for append | one call |
| Temporal delete (5.6.16) | `delete_evolution`: three DELETEs under one lock | an unknown id | one locked call |
| Temporal delete attribute, modify instance, delete instance (5.6.13 to 5.6.15) | `attribute_target` (calls `begin`, then releases the lock), then a DELETE or UPDATE, then `touch` | an unknown evolution, attribute, or instance | see gap 4 |
| Notification bookkeeping, `subs.rs` `record_outcome` | `sub_put`, then `commit` | | joins and commits whatever transaction is open |

## Gaps, inferred from the code

1. **A failure after a store write is committed.** Within one operation, a later call that fails
   (for example `add_instances` after `put`) makes the request answer an error. The earlier write
   stays in the open transaction, and `commit_writes` commits it. The client is told the operation
   failed while part of it is durable. No current input is known to reach this; it would take a
   store or I/O error between the two calls.

2. **A failed COMMIT can acknowledge another request's lost writes.** Requests overlap in one
   transaction. Suppose request B's COMMIT fails. The ROLLBACK then discards request A's pending
   writes too. A's own `commit()` afterwards finds no open transaction and returns Ok, so A is
   answered as acknowledged. The same holds for a failed commit by the notifier. This contradicts
   `docs/CONFIGURATION.md` ("a request whose sync fails ... must be treated as not acknowledged") for
   every request other than the one whose commit failed.

3. **In-memory mirrors run ahead of the commit.** The subscription mirror (`sub_put`,
   `sub_remove`) and the hosted-context loader are changed before the transaction commits. After a
   failed COMMIT and ROLLBACK they disagree with the file until a restart. The `names` and
   `census` caches are already handled: they are cleared on that path.

4. **Temporal instance writes can split across transactions.** In `delete_attribute`,
   `replace_instance`, and `delete_instance` (`src/store/sqlite/temporal.rs`), `attribute_target`
   opens the transaction and releases the writer lock. The DELETE or UPDATE, and `touch`, take the
   lock again without calling `begin`. A commit by another request or by the notifier in between
   would leave them in autocommit, as two separate transactions. The write gate does not prevent
   this, because commits do not take it.

5. **Purge reports all or nothing, but commits partially** (see the table).

None of these touches the result the reopen witness checks. The witness has no concurrent
requests, no failing store, and no purge. That is exactly why it cannot show them.

## Proposed per-operation commit and abort contract

The proposal keeps NGSI-LD's 207 semantics: a batch is not atomic, and its successful elements are
committed and acknowledged. It makes every operation inside a request all or nothing, and ties each
acknowledgement to the transaction that actually carried it.

1. **Unit of work.** A unit is one operation on one resource: one entity (or one batch element),
   one subscription or registration, one hosted context, or one temporal evolution. A unit opens a
   SQLite `SAVEPOINT` when it takes the writer, and holds the writer until it ends. All of its
   store calls run inside: entity, history, Scope, names, and census. It ends with `RELEASE` on
   success, or with `ROLLBACK TO` and `RELEASE` on any error. An aborted unit leaves nothing,
   whatever step failed. This closes gaps 1 and 4.

2. **Memory follows the database.** The subscription mirror, the hosted contexts, and the
   `names` and `census` caches change only when their unit is released. They are reverted, or
   reloaded from the file, when the enclosing transaction rolls back. This closes gap 3.

3. **Batch.** Each element is one unit. Released units form `success`, aborted units form
   `errors`, and the response is 201, 204, or 207 as today. A unit that wrote part of its payload
   by design (`noOverwrite`) is released. Whether to report it as an error must then be stated in
   the response contract, because its written part is committed. That is a reporting decision, not
   a storage one.

4. **Acknowledgement is tied to the transaction.** The writer gives each transaction an id, and
   keeps the outcome of recent ones. Each request records the ids of the transactions its units
   joined. Its commit step waits for those transactions and returns their outcome. It never returns
   Ok just because no transaction is open. A failed COMMIT answers 500 to every request with a unit
   in it. This closes gap 2. Group commit is unaffected: one sync can still cover many requests.

5. **Background writes are units too.** The notifier's bookkeeping is a unit and commits through
   the same path, so a failure there is reported to the requests that shared the transaction.

6. **Purge.** Each entity is a unit. A failure after some entities changed must not be answered
   as if nothing changed: report what was committed. Which status to use needs a reading of clause
   5.6.21 and is left open.

7. **Memory store.** A unit computes all of its changes first, then applies them and writes them to
   the log as one record. It applies none of them if any step fails.

8. **Unchanged.** Durability modes, the schema (version 2), response shapes for successful
   requests, and 207 partial commits.

Verifying the abort paths (rules 1, 2, 4, and 6) needs a store double that fails on demand, and
tests that run overlapping requests. Those are fault-injection tests, outside this review. They
should be written together with the change, not before it.
