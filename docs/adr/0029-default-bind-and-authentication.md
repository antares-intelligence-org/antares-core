# 0029. Default listen address and authentication

- Status: Accepted
- Date: 2026-11-26 (raised); 2026-11-29 (decided)
- Decided by: Bo, on 2026-11-29; the proposal and the wording below by Claude (Core engineer) [bot]
- Related: [0004](0004-configuration-from-the-environment.md), [0037](0037-v0-1-candidate.md)

## Context

When this record was raised, the broker listened on `0.0.0.0:1026` by default (the port Scorpio uses), so it was reachable on every interface of the machine. It has no authentication or authorization of its own: anyone who can reach the port can read, change and delete every entity, subscription and registration in every tenant. It was built to sit behind a gateway, as Scorpio's default deployment is, but a default that exposes an unauthenticated broker on every interface is a risk for anyone who runs it as documented. The conformance and benchmark harnesses already refused anything but an explicit loopback bind.

## Decision

The default listen address is `127.0.0.1:1026`. Antares Core v0.1 has no authentication of its own, so it binds to localhost by default as the safe default: only processes on the same machine can reach it. Atrium, now in design, is intended to be the way to expose it. Until then, Core is put behind an authenticating proxy on a restricted network. Bo's words: "Localhost yes but let's make sure we explain why we made that default and instruction why."

To listen elsewhere, an operator sets `ANTARES_BIND` explicitly, for example `ANTARES_BIND=0.0.0.0:1026`. Binding beyond localhost, including when Core and the proxy run on separate hosts or containers, lets anyone who can reach the port use it unauthenticated. So it is done only behind such a proxy, on a network restricted to it. The README, `docs/CONFIGURATION.md` ("Security notes") and the code (`DEFAULT_BIND` in `src/config.rs`) say why the default is what it is and how to change it.

Localhost is a default, not a security boundary. This record does not say that Core will always listen only on localhost.

Core is to be secure on its own. Bo, the same day: "make the caller work the next regardless of atrium. Core should be inherently secure." The next milestone below makes Core authenticate and authorize its own callers. Atrium then becomes defense in depth, not the only boundary.

## Alternatives considered

Keeping `0.0.0.0:1026` with stronger documentation: the warning would have been the only thing between a default installation and an open broker. Adding authentication to the broker for v0.1: it is a larger change than the release can carry, so it is the next milestone instead. Relying on Atrium permanently as the only boundary: rejected by Bo, because Core should be secure without it.

## Consequences

A default installation cannot be reached from other machines. Every deployment that serves other hosts must set `ANTARES_BIND`, and that includes a broker in a container: inside a container, `127.0.0.1` is the container's own loopback, so a published port reaches nothing until `ANTARES_BIND` is set to the container's interface. No harness changes, because each one already passes an explicit loopback bind (`conformance/launch_guard.py` and the benchmark scripts). The change is in the source tree, so the v0.1 candidate is built and qualified again on the commit that carries it ([0037](0037-v0-1-candidate.md)).

## Next milestone: Core authenticates and authorizes its callers

This is committed as the first milestone after v0.1. Core authenticates every caller itself, whether or not Atrium is in front of it, so that network location is no longer what grants access. The mechanism is still to be decided. The candidates are mutual TLS for callers across a network, and a Unix domain socket with file permissions for callers on a single host. The milestone includes:

- per-caller authorization, so that an authenticated caller can do only what it is allowed to do;
- an audit log of who did what.

Once it ships, Atrium is defense in depth, not the only boundary. Until then, in v0.1, the listen address and the proxy in front of Core are the only controls.

## Evidence

Bo's ruling of 2026-11-29; `src/config.rs` (`DEFAULT_BIND` and the test `default_bind_is_loopback_only`); `docs/CONFIGURATION.md` ("Variables", "Security notes"); `README.md`; `conformance/README.md` (launch guard).
