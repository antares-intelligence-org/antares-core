# Notification delivery

This page states what Antares Core promises about the notifications it sends after a write, and
what it does not. It covers entity subscriptions (clause 5.8) and Context Source Registration
subscriptions (clause 5.11). Configuration is in `docs/CONFIGURATION.md`; storage in
`docs/STORAGE.md`.

## What a write promises

Notification work for a write is queued when the write commits, never before, and runs off the
request. Changes to one entity are notified to each subscriber in the order they were committed,
one delivery at a time. Changes to one tenant's Context Source registrations and subscriptions are
likewise handled in commit order. For a registration and a subscription without `timeInterval`
that match, whichever was written first, the broker makes at most one initial attempt to notify
that subscription about that registration: on subscription when the registration was committed
first, `newlyMatching` when it was committed later. The attempt is made only if the work was
admitted to the notification queue and the pair was eligible (unexpired, and the subscription
active) at the commit. It is an attempt, not guaranteed delivery: work dropped because the queue
was full is never attempted, and an attempt that fails at the receiver is recorded and not retried
(see below). Later changes to the registration and updates of the subscription send further
notifications, and subscriptions with `timeInterval` are notified every interval instead, outside
these promises (see "Periodic notifications are outside this").

Context Source work is judged at the commit of the write that queued it. Expiry of the
registration and of the subscription, and whether the subscription is active, are read from one
clock reading taken at that commit, and the registrations or subscriptions it concerns are copied
then. Two writes made in either order therefore get the same answer, and the answer does not
depend on how long the work waited in the queue. One consequence is that a notification can leave
after something it concerns has expired, when the two coexisted unexpired at the commit.

Entity notification work differs in one respect: it reads the tenant's subscriptions, and their
status, when it runs rather than at the commit. A subscription deleted or expired before that
moment is not notified of the change; one patched before it is notified as patched.

The outcome of each delivery (`timesSent`, `lastNotification`, `lastSuccess` or `lastFailure`,
`timesFailed`, `status`) is recorded on the subscription the delivery was made for, after the
receiver answered. A failed delivery is recorded and is not retried.

## One bounded queue that drops

All notification work shares one bounded queue of `ANTARES_NOTIFY_QUEUE` places: a change to an
entity, the creation or update of a Context Source subscription, and a change to a registration
each take one place before anything is copied for them, and give it back when their work ends,
however it ends. When the queue is full, new work is dropped, not delayed: it is counted in
`/health` (`notifications.dropped`, with the work in progress as `notifications.pending`) and logged
as a warning naming the kind of work. Dropped work is not replayed. A subscriber that must not
miss a change has to reconcile by querying the broker, for example after a gap it detects or when
`dropped` rises. The queue is shared, so a burst of Context Source work can take places that
entity changes would otherwise have used, and the reverse.

## Delivery after a DELETE or PATCH

Context Source work keeps the subscription as it was at the commit that queued it. If that
subscription is deleted, or patched, before the work runs, the notification is still sent, to the
endpoint and with the content it had at that commit. Its outcome is then recorded as follows. After
a DELETE it is recorded nowhere. After a PATCH it is recorded on the patched subscription, since a
PATCH keeps the subscription's identity. If a subscription is deleted and another is created with
the same id, the outcome belongs to the first and is not recorded on the second: each subscription
carries an internal generation, set by the broker at creation, kept by every update, never shown
and never taken from a client. A PATCH of a Context Source subscription also queues the
notification an update sends (clause 5.11.7), to the endpoint the PATCH set.

A client that deletes or redirects a subscription should therefore expect notifications already
queued for it to keep arriving at the old endpoint for as long as the queue takes to drain.

## Periodic notifications are outside this

Subscriptions with `timeInterval`, entity and Context Source alike, are served by a ticker that
checks every second which of them are due. Their notifications do not take a place in the queue,
are not ordered with the work of writes, and are judged with the system clock when they run, not
at any commit. None of the promises above apply to them beyond the outcome being recorded on
the subscription it was made for.

## Backups, restores, and one writer per data file

Take a backup that SQLite considers consistent: with the broker running, use SQLite's online
backup (`sqlite3 <file> ".backup <copy>"`) or `VACUUM INTO` from a separate connection; or stop the
broker and copy the database file together with its `-wal` and `-shm` files. Copying the database
file alone while the broker runs can miss committed transactions that are still in the write-ahead
log. A memory store's data log is copied with the broker stopped. To restore, stop the broker and
put the backup in place of the data file. A backup made with `.backup` or `VACUUM INTO` is a
complete database by itself, so no `-wal` or `-shm` file of the database it replaces may remain
beside it.

Only one broker process may write a data file, and only one build. The SQLite store does not lock
the file against a second process, and builds that share a schema version open each other's files
without complaint. Subscriptions written by this build carry the internal generation member; an
earlier build that opens the same file does not know to hide it and shows it in responses. To go
back to an earlier build, restore the backup taken before the upgrade, accepting that writes made
since are lost, rather than pointing the earlier build at the newer file.
