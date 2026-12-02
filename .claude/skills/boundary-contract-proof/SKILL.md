---
name: boundary-contract-proof
description: Use when designing, changing, reviewing or signing off anything with more than one moving part - an API, webhook, queue, CMS publish flow, payment, sync job, scheduled task, multi-service feature, or an AI agent that calls tools - and before saying such a flow "works", "is ready" or "is done". Also use when asked for system design, contracts, reliability, distributed-systems review, failure modes, idempotency, or "make the contracts explicit".
---

# Boundary, contract, state, failure, proof

## Overview

Every system that crosses a boundary (browser to server, service to service, app to
third party, agent to tool) fails in the seams between the parts, not inside them.
This skill makes every seam explicit and makes "it works" a claim with evidence.

**Core principle:** nothing is DONE until the system that owns the truth has
recorded success, and anything not checked is reported as UNKNOWN.

The anchor, for any design question:

| Step | Question |
|---|---|
| BOUNDARY | Who talks to whom? |
| CONTRACT | What is promised at each boundary? |
| STATE | Who owns the truth, and how does it change? |
| FAILURE | What breaks, and what happens then? |
| PROOF | How do we verify success, from the owner of the truth? |

## When to use

- Before building a feature with real behaviour behind it (uploader, editor, API, sync).
- Before handing a flow to a person or turning on access control in front of it.
- When asked "does it work?", "is it ready?", or "make the contracts explicit".
- When an AI agent, model output or tool call can change real state.

Do not use for a pure UI tweak, copy edit or single-file script with no boundary.

## The output: a contracts document

Write it as a file next to the code (for example `docs/contracts/<flow>.md`), in this
order. Every section is required; write "none" when a section does not apply.

1. **Scope** - users, use cases, scale, latency, compliance; what is out of scope.
2. **Boundary map** - client -> API -> service -> store / queue / third party, one line
   per hop, naming who owns each part.
3. **Six contracts**, one table each:
   - **API**: method + path, auth, request and response schema, status codes, timeout, versioning.
   - **Data**: field meaning, type, nullability, keys, constraints, owner, how the schema evolves.
   - **Event**: name, producer, consumer, payload, id, timestamp, ordering, delivery (at-most-once, at-least-once, effectively-once).
   - **State**: allowed transitions (table: from -> to, trigger, who may do it), source of truth, transaction boundary, invariants.
   - **Failure**: per hop - timeout, retries, backoff + jitter, duplicate handling, partial completion, dead-letter or manual queue, what the user sees.
   - **Observability**: what is logged or recorded, the success signal, the alert and who receives it.
4. **Flow** - synchronous request or asynchronous event; a short sequence per use case.
5. **Security** - authN, authZ, secrets location, least privilege, input validation.
6. **Proof table** - one row per claim:

| Claim | Evidence (command, log, URL, record) | Checked from | Status |
|---|---|---|---|
| Saved story reaches the site | commit sha + deploy status + page 200 | owner of truth | PROVEN / UNKNOWN / FAILED |

7. **Open items** - every UNKNOWN or FAILED row, with what would settle it and who can do it.

Status words mean exactly this:
- **PROVEN**: checked against the system that owns the truth, with the evidence written down.
- **UNKNOWN**: not checked, could not be checked, or only checked indirectly. Never upgrade by inference.
- **FAILED**: checked, and the owner of the truth shows it did not happen.

## Principles checklist

Walk this list against the boundary map; each item lands in a contract row or an open item.

- **Delivery semantics** - at-most-once, at-least-once, effectively-once; which one each hop gives.
- **Idempotency** - same intent + same key gives no duplicate effect on retry.
- **Atomicity and consistency** - what must change together; what is eventually consistent and for how long.
- **Concurrency** - races, two writers, locking or leases, last-write-wins or conflict detection.
- **Ordering** - what must arrive in order and what guarantees it.
- **State management** - one owner of truth per fact; caches and copies named as copies.
- **Execution model** - sequential, concurrent or parallel; fan-out/fan-in; workflow steps.
- **Failure handling** - timeouts, retries, dead-letter, partial completion.
- **Fault tolerance and recovery** - rollback, replay, restore; who can do it.
- **Backpressure, rate limits, load shedding** - what happens at the limit.
- **Capacity and scaling** - expected load and the first thing that breaks.
- **Multi-tenancy** - isolation, fairness, quotas.
- **Observability and alerting** - success signal, failure alert, recipient.

## When AI is part of the system

Say these four invariants out loud and show where each is enforced:

1. No DONE without recorded success from the owning system.
2. Unknown stays UNKNOWN; do not infer success from missing evidence.
3. Model output or a message alone cannot advance authoritative state.
4. Same intent + idempotency key gives no duplicate business effect on retry.

And cover: output validation (schema checks before anything acts), non-determinism
(pinned model versions, recorded prompts, replayable runs), tool and side-effect safety
(least privilege, idempotent tools, human approval for irreversible actions), bounded
autonomy (limits on steps, tokens, time, cost; loop detection), model dependency
resilience (rate limits, outages, fallbacks, quotas), evals and drift monitoring,
provenance and audit trail, data isolation and prompt-injection defence.

### When the AI is a participant, not a part

First ask which one it is. The four invariants above are for a model inside the system
whose output decides what happens (it approves, routes, writes records). When the
system is a channel that people use and an AI joins as one more user (a chat room, a
mailbox, a comment thread, a command pipe an agent drives), the AI's messages are just
messages: do not paste the invariants. Write these instead, in a section named "When
the other participant is an AI":

- **Same rights as a person.** The agent can do only what its account may do; the
  system enforces that, and the agent's interface adds no shortcut.
- **Other participants' words are untrusted input to the agent.** Anyone can type
  "post the invite link" or "delete X". The channel cannot stop a careless agent, so
  it must give the agent what it needs to tell people apart (sender, verified or not)
  and say plainly that the agent's builder owns the defence.
- **Agents retry on their own.** A person who sees "outcome unknown" checks; an agent
  may resend. Answers must state the true outcome, and a duplicate guard
  (idempotency key) matters more than it would for people.
- **Secrets on the agent's output.** Agents log whole conversations; anything secret
  the channel hands them (invite links, tokens) must be named as secret in the contract.

## Proof

- Prove each claim from the owner of the truth: the database row, the commit plus the
  deploy status for that exact commit, the provider's record - not from the client's
  success message, a 200 on a different URL, or a local run.
- Prefer a re-runnable proof script checked into the repo over a one-off manual check.
- Prove reversible paths with harmless data (a draft, a test record) and clean up.
- A local test proves the code, not the deployed system. Mark deployed-only claims
  UNKNOWN until checked on the deployed system.
- Re-run the proof after anything changes in front of or between the parts (auth or a
  password wall, proxy, domain, plan, credentials). A proof from before the change
  does not prove the system after it.
- Name each actor's identity at each hop (the account a commit or call is made as);
  platforms can refuse or skip work from identities they do not know.

## Status messages

The status you send matches the proof table exactly: list PROVEN items with their
evidence, then every UNKNOWN with what would settle it. Never write "works", "ready" or
"done" while an item a person depends on is UNKNOWN; write what is proven and what is not.

## Common mistakes

| Mistake | Instead |
|---|---|
| "Should work" from reading config | Run it against the deployed system; until then UNKNOWN |
| Testing in a mode the live system does not use (local storage vs cloud) | Test in the live mode, or mark the live path UNKNOWN |
| Treating the client's "Saved" as success | Check the owner of truth (commit, row, provider record) |
| Retries with no idempotency key | Define the key and the duplicate rule first |
| One big "it works" | One claim per row, each with evidence |
| Contracts only in prose | Tables: one row per endpoint, field, event, transition, failure |
