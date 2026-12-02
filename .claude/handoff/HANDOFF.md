# Hand-off: branch `stall-fix`

Read this first, then `stall-fix-report.md` in this folder.

## Rules for this work

- Load the skills in `.claude/skills/`: `boundary-contract-proof` for anything with more than one moving part (every answer the code gives must state the true outcome; unknown stays UNKNOWN; a proof row in `docs/contracts/pipe-mode.md` is PROVEN only with a test name and commit), and `house-writing` for every reader-facing word (README, docs, CHANGELOG, user-visible sentences in code); run its ship check before committing.
- Bug fixes: write a failing test first, then fix, then show it passing.
- Toolchain is pinned in `rust-toolchain.toml` (1.98.1). Use `--locked` on every cargo command. No new crates without asking the owner (the repo has a 30-day crate-age rule: `scripts/crate-age-check.sh`).
- Before any commit: `cargo test --locked --workspace`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`.
- Do not push to `main`, merge, tag or release without the owner's explicit OK. Pushing commits to `stall-fix` is fine.
- Commit messages end with the session attribution lines your harness gives you.

## Where things stand

`main` holds `socketchat pipe` (0.7.0, merged and pushed). `stall-fix` branches from `main` at 177d454 and fixes a bug found while hardening pipe mode.

The bug: `Client::sync` synced servers one after another with a 30 s request timeout, a per-read handshake limit with no overall bound, and no idle check. A slow or silent server, possibly hostile, held up every room and command in `socketchat pipe` and in the chat screen.

Commits on `stall-fix`:

| Commit | What |
|---|---|
| d09e463 | Failing tests that reproduce the stall (30 s, 75 s) |
| 7f83893 | Fix: 2 s quiet limit per request, one overall opening limit, patient limits for file transfer and one-shot CLI commands, chat screen retries a down server in the background |
| 5f8e006 | Docs and CHANGELOG `## Unreleased` |
| 4d9ecbe | Chat screen: words that come back to the box go after words already there |
| f63b393 | Review round 1: quiet clock counts raw TCP bytes (not TLS records), sign-in moved into the background try, backoff 1 s doubling to 60 s with jitter, `disconnected` names the server in the pipe test |
| e6f2cac | Server retention sweep in batches of 500 with a 2 ms pause, off the async workers |
| 8c53c9e | Chat screen: a held text kept back in a room that is not open is named and comes back with Up; older words above newer |
| 8b08729 | Docs for round 1 |

Workspace suite: 1,232 passed, 0 failed on macOS (builder); 1,231 passed, 0 failed on Linux, where one macOS-only test does not run.

## Next steps, in order

Steps 1 and 2 are done: see "Re-review of round 1" and "Flaky test" at the end of `stall-fix-report.md`. Every item is ADDRESSED; the flake was a race in the test, fixed in the test.

1. **Done: scoped re-review of review round 1** (diff `4d9ecbe..8b08729`). Verdict each item ADDRESSED or NOT, with file:line, and look for new breakage in that diff only. The items:
   1. (Critical) The quiet clock counted decrypted TLS records, so honest links below about 64 kbit/s were cut while bytes flowed. Required: count raw TCP bytes; test at 1 KiB per 250 ms with a reply over 16 KiB must stay connected.
   2. (Important) A server that says hello and then goes silent cost about 2 s of every 3 s, forever, because sign-in and the following sync ran in the loop and retries were a fixed 1 s. Required: sign in inside the background try, backoff with jitter, and true "how long" sentences in the docs.
   3. (Important) The server's hourly retention sweep held the single DB mutex with unbatched deletes; a sweep over 2 s would drop every client at once. Required: batched, off the async workers, requests served during a big sweep; trade-off stated in the Failure rows.
   4. (Important) A PROVEN row claimed `disconnected` names the silent server without a test assertion.
   5. (Important) CHANGELOG said a held message kept back in a room that is not open goes back in the message box; it did not.
   6. Docs: requests of a few hundred KB on uplinks below 128 kbit/s get upload allowance + 2 s.
   7. Docs: lossy or congested links see more `disconnected`/`reconnected` and more `outcome-unknown` than before.
   8. Older words above newer in the box (reverse-order race).
   9. Contracts: the CLI opening now has one overall 10 s limit.
2. **Done: the flaky test** `pipe_invite_lets_a_new_member_in_verified` (failed once in an extra run, no panic text kept, passed 9 reruns). Run it in a loop with output captured; find the cause before changing anything.
3. **Re-check the 2 s quiet limit against real latency** if the owner asks: the planned Ephemeral chat page will run the aarch64 binary in a browser Linux VM whose network goes through a WebSocket relay; measure round-trip there before relying on 2 s.
4. When the re-review is clean, tell the owner it is ready to merge. The owner decides.

## Known and left for later (not blockers)

- A server that lets a try sign in and then goes silent costs 2 s each time it is taken back (spread out by the backoff). Documented.
- A server that keeps answering but slowly (trickling bytes) can still hold every room up to 30 s per request. Closing that needs each server's network waits to run side by side. Documented as an open item.
- `Screen::redial()` and `online()` read the store every loop turn and draw (cheap, unmeasured).
- A `Timeout` in `resolve_pending` before a post can answer `outcome-unknown` for a text that never went (cautious, not false).
- Closed and Left can print `closed` twice if they land in different batches.
- `restart_server` and `blackhole` in `crates/socketchat/tests/pipe.rs` reuse a released port; retries are bounded and fail loudly.
- Connect-time `Net(Disconnected)` is classed `outcome-unknown` though nothing posted.
- `HeldEnded` doc says one event per held text, but `drop_held` emits none.
- A room that ends late in a sync round answers a held text `failed` "connection dropped" instead of `not-allowed` ("not sent" is still true).
- `invite` in the pipe re-derives core's admins-only check instead of matching a typed refusal.
- A server stays in the pipe's `down` set if it leaves the sync list while unreachable.
- A rename made while the pipe was off is never reported as `renamed`.
- No decoy fixture pins the one-level member regex in `scripts/binary-sha256-test.sh`.
- `close_vote`, `invite_confirmed` and a refused `save` are proven in code only, not through the binary.

## Decisions waiting for the owner

- A `history` command in the pipe (lets a program settle an `outcome-unknown` send by itself), or a client-chosen idempotency key on `send`.
- The Ephemeral chat relay (a Cloudflare Worker with Durable Objects on a separate free account) and the `/ephemeral/` page: the design spec lives outside this repo and is not available here.
