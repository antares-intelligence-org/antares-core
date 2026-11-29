# Write sessions: design and implementation plan

This is a design for review, built on `docs/WRITE_ATOMICITY.md`. Steps 1 to 4 and the notifier's
write gate are implemented (see "Status" at the end). Step 4 covers purge only; the `noOverwrite`
reporting decision is still open. The sections below describe the
code as it was at 38ab43c, before step 1. The normal-operation contract that every step must keep green is `tests/write_contract.rs`. It covers
ordinary successful writes, ordinary validation rejections, and legitimate 207 partial acceptance.
Abort paths are not tested here: they need fault injection, which belongs with each step's
implementation.

## The interfaces today

- **Stores.** `AppState.store` is an `Arc<dyn EntityStore>`. Its write methods are `put`,
  `insert_new`, `remove`, `sub_put`, and `sub_remove`, and `context_put` and `context_remove`
  go through `sub_*`. The temporal writes are `add_instances`, `mark_deleted`,
  `delete_evolution`, `delete_attribute`, `replace_instance`, and `delete_instance`.
  `commit()` makes the request's writes durable. Each SQLite write method locks the one `Writer`
  for its own call only, and `Writer::begin` joins the open transaction or opens one.
- **Commit.** `commit_writes` (`src/http/mod.rs`) calls `store.commit()` after every mutating
  request. `Writer::commit` returns Ok when no transaction is open. Notification bookkeeping
  (`subs.rs` `record_outcome`) writes and commits on its own.
- **Write gate.** `state.write_gate` (a tokio mutex) is held around each service or handler
  write block, so read, compute, and write are serialized. The commit does not take it, and
  neither does `record_outcome`. In the entity, temporal, context, and create and delete paths,
  every store call inside a gated block is synchronous. Three blocks await JSON-LD processing
  between their read and their write: PATCH of a Context Source registration
  (`csources.rs`, `csr::patch`), of a Context Source subscription (`csubscriptions.rs`,
  `csub::patch`), and of a subscription (`subscriptions.rs`, `subs::recontext`).
- **A lost-update window, read from the code and not reproduced.** `record_outcome` rewrites a
  subscription (`timesSent`, `lastNotification`, `status`) without the gate. If it runs during the
  await of a subscription PATCH, the PATCH writes its copy, which was read before, and the
  notifier's counts are lost. This needs only normal operation: a notification delivered while
  the same subscription is being patched.
- **Caches.** The SQLite store mirrors subscriptions, and hosted contexts, in memory: `sub_put`
  updates the mirror before the commit. `contexts::add` and `contexts::delete` update the JSON-LD
  loader after the store call. Only the `names` and `census` caches are cleared on a failed COMMIT.
- **Memory store.** It has no transactions. Every write changes memory and appends to the log at
  once, and `commit` syncs the log.

## Two designs

**A. A per-request session that owns an exclusive transaction.** The session would take the
writer at the request's first write and hold it until the response, with each operation as a
savepoint and one COMMIT at the end. Attribution would be trivial. But the writer is a
`std::sync::Mutex` held by synchronous calls, and a request awaits between its writes: JSON-LD
expansion and forwarding to Context Sources in batch handlers, and the notifier. A mutating request
would then block every other writer for its whole duration, and group commit across requests would
end. It would need an async-owned writer, or a dedicated writer thread, and handler restructuring.
That cost is not justified when design B gives the same guarantees.

**B. Units, tickets, and publication at commit (recommended).** The design keeps the shared
transaction and group commit, and adds three things:

1. **Unit.** `EntityStore::write_unit(f)` locks the `Writer` once, joins or opens the
   transaction, and opens a `SAVEPOINT`. It runs `f` with a handle whose methods write through the
   already-locked writer (the same SQL as today's methods, refactored as
   `fn put_with(w: &mut Writer, …)`). A unit never spans an `.await`. In the three PATCH paths
   that await, the read and the computation stay where they are, under the gate, and the unit
   then writes the result. On Ok it calls `RELEASE` and returns a `Ticket` (the
   transaction's generation). On Err it calls `ROLLBACK TO` and `RELEASE`, drops the unit's
   pending publications, and returns the error. A COMMIT needs the writer lock, so no COMMIT, by
   any request or by the notifier, can split a unit. Every gated block today is synchronous, so it
   fits in a closure unchanged, and the three awaiting PATCH paths keep
   their await outside the unit.
2. **Session.** `commit_writes` runs the request inside a tokio `task_local` `WriteSession`.
   `write_unit` adds its ticket to the current session. `EntityStore::settle(&session)` replaces
   `commit()`:
   - a session without tickets returns Ok without a COMMIT;
   - if a ticket's generation is still open, it COMMITs and records that generation's outcome;
   - otherwise it returns the outcome already recorded for that generation.

   It never returns Ok just because no transaction is open. Outcomes are kept for a bounded number
   of recent generations. A ticket older than that fails closed, with 500. The notifier opens its
   own session around `record_outcome` and settles it. It also takes the write gate around
   `record_outcome`'s read and write, which closes the lost-update window above. Every subscription
   writer then holds the gate, so a PATCH's read stays current until its unit writes.
3. **Publication at commit.** The unit handle has `publish(Box<dyn FnOnce() + Send>)`. Pending
   publications belong to the transaction. They run after its COMMIT succeeds, in unit order, and
   are dropped on ROLLBACK. The subscription mirror, and the loader store and removal in
   `contexts.rs`, move into publications. A read-for-write of a subscription (PATCH of a
   subscription or a registration) reads the pending value first, as `get_for_write` already does
   for entities, so two updates in a row cannot work from a stale mirror.

**The memory store keeps its semantics.** `write_unit(f)` runs `f` on the store itself:
immediate apply and log, as today. `publish` runs its closure at once, the same order as today.
`settle` is today's `commit`: one log sync, or Ok without a data file. Nothing observable about the
memory store changes, and the contract tests run against it to show that.

**Isolation, compared with A.** GET requests read committed data only, as today. A unit reads
pending writes of earlier units, which is the current `get_for_write` behaviour. That is safe under
B: a transaction that fails takes all of those units with it, and every request holding one of its
tickets is answered 500. No acknowledged state is ever built on a lost write. Every operation is
all or nothing, and every acknowledgement names the transaction that made it durable. Those are
the guarantees A would give, without serializing whole requests.

## How requests work under B

**An ordinary successful write.** The handler validates and expands. Inside the gate, the service
function runs one unit, which does the read-for-write, `ops`, `put`, history, Scope, and its
publications, then calls `RELEASE` and returns its ticket. `commit_writes` settles. The COMMIT,
group-committed with any other open units, succeeds. Publications run, and the client gets 201 or
204. That is the same status, body, stored state, and history as today.

**An ordinary validation rejection.** Most rejections happen before any unit: JSON, `@context`,
`validate_attributes`, `reject_nulls`, and subscription and context validation. The rest happen
inside a unit before its first write: an unknown entity, a missing attribute or instance, a type
change, AlreadyExists. Either way the unit, if any, is rolled back to its savepoint. The session
has no ticket, settle returns Ok without a COMMIT, and the client gets the same 4xx as today, with
nothing stored or published. Today's rejected requests also trigger a COMMIT of whatever other
requests left open. Under B they do not: those requests commit through their own settle, so nothing
observable changes.

**A legitimate 207.** Each batch element is its own unit. Elements rejected by validation get no
unit. Elements whose unit fails are rolled back and listed in `errors`. Released elements are
listed in `success` (and `created`) and keep their tickets. Settle commits once. If it succeeds,
the response is today's 207, 201, or 204, and the success part is durable. If the COMMIT fails,
none of the batch was made durable and the response is 500, which is the existing rule for a
failed sync. Batch update with `noOverwrite`, where an element's instances were partly written, is
a successful unit. Whether it is listed under `errors`, as today, is a reporting decision recorded
in `WRITE_ATOMICITY.md`. The contract test pins today's answer.

## The runtime seam to change first

The first change is `EntityStore::commit` and its two callers, `commit_writes`
(`src/http/mod.rs`) and the notifier (`src/subs.rs`), together with `Writer::commit`
(`src/store/sqlite/mod.rs`). Today `Writer::commit` answers Ok when no transaction is open.
Step 1 replaces `commit()` with `settle(&WriteSession)`, adds a generation counter and the outcome
ring to `Writer`, and makes each existing write method that calls `begin` record its generation in
the current session. No unit exists yet. It is the narrowest seam and closes gap 2. Every later
step needs tickets. On the success path its only observable effect is that requests with no writes
stop issuing a COMMIT.

## Plan

| Step | Change | Closes | Must stay green | Tests added with it |
|---|---|---|---|---|
| 1 | `settle`, `WriteSession`, generations, outcome ring; the memory store maps settle to commit | gap 2 | `tests/write_contract.rs`, the reopen witness, the unit suite | settle with a store double that reports a failed COMMIT |
| 2 | `write_unit` with SAVEPOINT. Move into units: `service` create, upsert, modify, delete_attribute, reduce, delete; the temporal API writes; subscriptions, registrations, and contexts; notifier bookkeeping (already under the gate) | gaps 1 and 4 | same | a unit whose second write fails leaves nothing |
| 3 | publication at commit, with a pending overlay for subscription read-for-write | gap 3 | same | the mirror after a rolled-back transaction |
| 4 | purge and `noOverwrite` batch reporting, after a reading of 5.6.21 and 5.6.9 | gap 5 | the contract, with the pinned `noOverwrite` check updated only by that decision | as decided |

Each step is one reviewable change with no schema change (version 2 stays), no new configuration,
and no change to the memory store's observable behaviour.

## The normal-operation contract

`tests/write_contract.rs` runs offline and in process, with no socket. It covers three
configurations: the memory store with a log (`flush`), `sqlite-flush`, and `sqlite-fsync`. For
each one it checks:

- **Successful writes:** create, Update, Append, Merge, Partial Attribute Update, Replace
  Attribute, Delete Attribute, Replace Entity, and Delete Entity each answer their success status.
  Each one's state is served to the next request, and on SQLite its history gained a record.
  Subscriptions and hosted contexts can be created, updated, and deleted, and the list endpoints
  agree with each request.
- **Validation rejections:** twelve ordinary invalid requests (eleven on the memory store, which
  has no temporal API) each answer their 4xx, and the whole observable state stays identical:
  entities with system members, their temporal evolutions, subscriptions, and hosted contexts.
- **207:** mixed batch create, upsert, update, merge, and delete answer 207 with the right
  `success` and `errors`. The success part is applied and the failed part leaves its targets
  unchanged. Batch update with `noOverwrite` pins today's reporting.
- **Reopen:** after the app, its tasks, and its runtime are dropped, a newly built broker serves
  the same observable state.

Each step above must pass it unchanged, apart from step 4's decision.

## Status

**Step 1 is implemented.** `EntityStore::settle(&WriteSession)` (`src/store/session.rs`) replaces
`commit()` in `commit_writes` and in the notifier. The SQLite writer numbers transactions, records
the generation in the current session on `begin`, and keeps the outcome of the last 4096
(`OUTCOMES_KEPT`). A write outside any session marks the open transaction unowned, and the next
settle commits it. `commit()` stays for direct callers. The memory store's settle is its commit.
`src/store/sqlite/settle_tests.rs` checks shared, idle, failed, aged-out, and unowned cases. The
failed case is a COMMIT that SQLite rejects: a TEMP trigger violates a deferred foreign key
(`src/store/sqlite/faults.rs`, test only, nothing written to the file).

**The lost-update window is closed ahead of step 2.** `record_outcome` takes the write gate around
its read and write (`Notifier` holds `AppState::write_gate`). `src/notify_gate_tests.rs` plays a
PATCH that holds the gate across an await while a notification is delivered. It failed on the
step 1 commit with `timesSent` lost, and passes with the gate. Every delivery path runs in a
spawned task, never under a request's gate, so the notifier waiting for the gate cannot deadlock
a request.

**Step 2 is implemented, with one change to the plan.** Every SQLite write method runs as a unit
(`SqliteStore::write`, `src/store/sqlite/txn.rs`), not only the service-level ones: a SAVEPOINT that
is released, or rolled back with the census changes, sequence numbers and name ids it handed out.
`EntityStore::write_unit` (helper `store::unit`) wraps the service operations that make several
store calls: create, upsert, modify, delete attribute, reduce and delete. Their store calls nest
inside it as units of their own, so a failure the caller handles undoes only that call. Instead of a
unit handle, the units of one thread are serialized by a unit lock that commits also take, so no
commit splits a unit, and the store's ordinary methods are used inside. The ticket is recorded when
the outermost unit is released, so a rolled-back unit records none, and an open transaction with
no released unit is rolled back. The temporal instance operations read their target and write in
one unit under one writer lock, which closes gap 4. The memory store's `write_unit` runs the
closure as is.

`src/http/write_failure_tests.rs` makes a later store call fail with a TEMP trigger
(`faults::fail_statement`): create, update and delete with a failing history write, and temporal
instance and attribute deletes with a failing last step. All five failed on a227d2a and pass now.
`src/store/sqlite/unit_tests.rs` checks a failed unit, a handled failure inside a unit, and four
threads writing two-write units while a fifth commits in a loop.

**Step 3 is implemented, and covers notifications too.** The SQLite store queues its subscription
mirror changes on the transaction (`txn::Pending`), and `EntityStore::publish` queues any other
effect. They run after the COMMIT succeeds, in order, under the writer lock, and are dropped with a
unit or transaction that is rolled back. `contexts.rs` publishes the loader's store and removal
this way. So do the entity change notifications (`service::publish`), Context Source registration
changes, and Context Source subscription matching, because a notification about a write that was
then rolled back is the same defect as a mirror that runs ahead. Each is published inside the
write's unit. `sub_get` inside a write session reads the transaction's pending subscription write
first; outside one, it reads committed subscriptions only. The memory store runs a published effect
at once, as before.

`src/http/write_failure_tests.rs` makes the COMMIT fail with the deferred-constraint fault: a
created subscription, a deleted subscription, a hosted context and an entity notification. All four
failed on f942983 and pass now. `src/store/sqlite/publication_tests.rs` checks the read-for-write
overlay, which also failed on f942983, and that a publication runs after a successful COMMIT and
never after a failed one, which needs the new API and so was not run before.

**Step 4 is implemented for purge; the `noOverwrite` reporting is not.** Purge Entities
(`service::purge`) now changes its matches in one write unit, under one hold of the write gate,
after collecting them as before. An entity deleted meanwhile (404) is skipped as before. Any other
failure rolls the whole local purge back, with its history and notifications, so the error answer
it already gave is now true: nothing was purged locally. The time budget (`within_budget`) can only
stop a purge before its unit starts, because the unit runs without an await. This needed no reading
of 5.6.21 beyond the current behaviour: successful purges answer as before, and only the
partially-committed failure is gone. The trade-off is that a large purge holds the write gate, and
an async worker thread, for its whole duration rather than per entity.

On the memory store a purge is not atomic: its `write_unit` runs the closure as is, and the memory
store cannot undo a write. A memory-store write fails only if its log cannot be written.

Batch update with `noOverwrite` still lists an element whose instances were partly written under
`errors` while committing the written part (`batch.rs`). That is a response-contract decision that
needs a reading of 5.6.9 and a ruling. It was not changed, and the contract test still pins today's
answer.

`src/http/write_failure_tests.rs` fails the second of three purged entities with a conditional
TEMP trigger (`faults::fail_statement_where`), for a delete purge and an attribute purge. Both
failed on b60458c, with the first entity changed behind a 500, and pass now. A successful purge is
checked to answer and change as before.
