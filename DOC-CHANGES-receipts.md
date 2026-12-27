# Doc changes for the membrane agent: driver receipts are in the journal (#1143, operator 12-27)

cliffvm cannot edit membrane's docs; apply these with the cliffvm commits "doc changes: driver receipts...", "tests, red first: ...", "driver receipts are outside writes...".

An effect's receipt is an OBSERVATION (what the world answered, and when): the engine cannot derive it again and a replay runs no effects, so it belongs in the journal, where the time index and a past view read it.
Before: stamped `trigger:field:driver:<verb>` (a derived write: stored in the row, never journalled), so a replay lacked it (`seat-tests/tests/host_loop.rs` left `_result`/`_rc` out of its comparison).

## What is a receipt (exactly)

The engine writes two properties when a driver effect finishes (`cliffvm:src/fields.rs` `run`, the `core.effect_receipts()` loop, writer `driver:<verb>`): `<verb>_result` (the record `{id, status, rc, head, finished, ...}`) and `<verb>_rc` (its `rc`).
The verbs are `cliffvm:src/drivers.rs` `VERBS`, eight of them (the others left the engine, DOC-CHANGES-1143.md section 1):

| class | verb | receipt properties |
|---|---|---|
| `Store` | `run` | `run_result`, `run_rc` |
| `Http` | `listen` | `listen_result`, `listen_rc` |
| `Request` | `respond` `verify` `mint` `stream` `send` `end` | `<verb>_result`, `<verb>_rc` each |

Not receipts, and unchanged: `stderr`, `status`, `stdout`, `<verb>_result` of Command/Channel/Cron/Fetch/SqlQuery are gone with their verbs; what a PEER makes of an effect (`os::Process:x.status`, `cron::Cron:x.fired`, ...) is the peer's own graph, a foreign replica (`ns::...`, stamp `link:val`): RAM only, never stored, never journalled, and it stays so;
`direct:consumed` (the verb's slot emptied to `""` the moment it is written) is derived and re-derived by a replay; the refusal receipt below.

**The refusal (`driver:refused`) is NOT journalled (proposal, not approved).** It is the engine's own answer to the verb write (a declared `VERB` signature that does not match; a write by a script or a peer): a replay of the verb write refuses it again, with the same text, so a journal line would be a second copy that a replay would then have to drop or double.
The engine can re-derive it, so it stays a derived write (`trigger:field:driver:refused`); the receipt of an effect that RAN is the only thing it cannot re-derive. If the operator wants refusals in the time index as lines of their own, that needs the replay to know it is replaying (a state of the host), which this change does not add.

## What changed

- `cliffvm:src/host.rs` `stamp_driver_writer`: `drain_apply` stamps the receipt of a driver verb `host:driver:<verb>` (an OUTSIDE write, `is_outside`) instead of `trigger:field:driver:<verb>`. `journal_push` then keeps it: `Line::Write {ts, writer: "host:driver:<verb>", eid, prop, new}`, the `ts` of the round that drained it, the row's writer the same stamp.
  The writer name `host:driver:<verb>` is mine (proposal, not approved); it follows `host:door`, `host:boot`, `host:virtual:<setter>`.
- `Host::replay` hands a line with a `host:driver:` writer to the engine as `field:driver:<verb>`, the engine writer it had live.
- Nothing else: the journal format is the same (a `Write` line; the writer is a string), the stored journal (`c_journal`), `journal_next`, the elision, the replay loop.

## Questions asked of the design, and the answers (tests: `cliffvm:tests/receipts_journal_1143.rs`)

- **Does replaying a receipt run a setter again?** It runs the setters that read it, ONCE, as the live run did (the engine gets the same write, with the same writer, in the same order). A replay used to have no receipt, so the setters that react to one did not run at all and what they wrote (a counter, the next effect, a state) was missing from a replayed graph; now they are re-derived like any reaction to an outside write.
- **Does an effect run twice? Does a write double?** No. The effect: the replay host has `effects: false` (no store, no driver thread): a verb write is only consumed (`direct:consumed`), whoever wrote it (a person's journalled line, or a setter's derived write re-derived). What a setter writes in answer to a receipt is derived (`trigger:field:<setter>`), so it is not journalled: the journal holds each receipt once and the setter's effect (a next verb write) is not in it (test: the second statement is asked by a setter on the first receipt; the live journal and the replay's own journal are equal line for line). A replay into a host with effects ON would run the verb writes of the journal again; that was so before this change and is not a supported use (`Options.effects`: "off for a replay").
- **A receipt written by a driver in the replay host?** There is none: effects off means no driver, so nothing writes a receipt except the journal's own lines (and the engine's derived refusal). The journalled value is applied as it was, `finished` (the system clock of the effect) included.
- **Replay equals live including receipts?** Yes for values and writers of every entity and row (test: live seat with two `Store.run` statements, the second asked by a setter, and a refused write; `host_loop`: the door's `listen` and two `respond`s). The rows' `changed` clocks are the store's own bookkeeping read from the host's clock, not from the line: they are not part of the comparison (they never were reproducible: `a_pack_entity_written_outside...` fails on them in this tree, before this change).
- **Virtual classes.** `Request` and `Http` are VIRTUAL in the seat (`door.c1f`): a line about a virtual entity is never journalled (`is_virtual_line`), so their receipts (`respond_result`, `listen_result`...) are NOT in the seat's journal, as nothing about them is. In the seat the journalled receipts are `Store.run` on stored entities (and any verb on a class that is stored). The journal-side change is the same for all; the seat's door is as it was.
- **Old journals.** A journal written before has no receipt lines and replays as before (test: the journal of the live run with the receipt lines removed replays; `run_result` is only the refusal, `ran` is 0). No format break, nothing to migrate, nothing to ask. A new journal read by an OLD cliffvm: the line is a plain write with an unknown writer string, applied as an outside write of the effect's answer; it replays with the receipt (old cliffvm stamps it `host:driver:...` as given).

## Size cost

One `Store.run` that finished adds two lines: `run_result` about 200 bytes for `{id, status, rc, head, finished, changes}` and `run_rc` about 105 bytes (measured on the test's statements, `head` "0 row(s)"). So about 300 bytes a call. The `rows` of a RETURNING statement are in the receipt in full (as many bytes as the rows); `head` is cut at `HEAD_CHARS` (4000 characters) by the driver. Receipts of the door (`listen` about 250 bytes; `respond` about 190 + 110 per request) would cost that only for a stored `Http`/`Request`; in the seat they are virtual and cost nothing.
The stored line (`c_journal`) is always whole. The RAM copy of the journal: `JOURNAL_RAM_MAX_BYTES` (`Host::set_journal_ram_max_bytes`) is UNSET by default (0), so receipts are kept in RAM like every outside write; when the owner sets it, a line longer than that is kept in RAM as `{"elided_bytes": n}` only (the stored line stays whole; a replay reads the store). That threshold is the owner's number and this change adds none.

## docs/cliffvm.md (membrane): lines to change

- l.269 (the Cron pack, "Restart"): replace "**Replay** runs no driver (no store, no timer): the journalled `arm_result` lines re-derive `fired`, `due`, `dropped` and what a setter on `fired` did, and nothing fires again." with: "**Replay** runs no driver and no peer, and fires nothing. There is no `arm_result` (the `Cron.arm` verb left the engine): the timer is the cron peer's, and what the peer says (`cron::Cron:<name>.fired`) is a foreign replica, RAM only, never journalled. So a replay does NOT re-derive `fired`, `dropped`, `late` or what a setter on `fired` did (their cause is not in the journal); the rows keep them across a restart. What a replay does re-derive is what follows from the journalled writes of the seat's own entities (`schedule`, `enabled`)."
- l.350-351 (host loop): "The JOURNAL holds the outside writes only. Derived writes are never in it: replay re-derives them (`Host::replay`)." add: "A driver's RECEIPT (`<verb>_result`, `<verb>_rc` of `drivers::VERBS`, stamp `host:driver:<verb>`) counts as outside: an effect's answer the engine cannot derive again, kept with its time; the refusal (`driver:refused`) is derived and is not."
- l.353-355 (the test): "A driver's receipt (`*_result`, `*_rc`) is an effect's answer and is not re-derived: a replay runs no effects, so the comparison leaves those props out." becomes "A driver's receipt is journalled: the comparison includes it (`*_result`, `*_rc`), and `cliffvm:tests/receipts_journal_1143.rs` shows the journal lines, the replay, a setter that reacts to a receipt (once), and a journal without receipts."
- l.239 and the line that says the journal "holds ALL outside writes": add the receipts to the list of what an outside write is.
- docs/graph-link.md l.99: "A read-once and a query answer are receipts of the effect (like `Fetch`/`SqlQuery`, journalled, `docs/cliffvm.md:280`): a replay applies them and never asks." is not true of today's engine (Fetch and SqlQuery left; a peer's answer is a replica). Say: "A `val` is an outside write by the link driver, RAM only: a replica is never stored or journalled. The journalled receipts are those of the seat's own driver verbs (`host:driver:<verb>`)."
- docs/semtext-and-legs.md l.148: "the Fetch driver's receipt is a derived write (`driver:request`)": Fetch is gone; a driver receipt is now journalled (outside), and a MAPPED class is still journalled whole for the reason that holds there (a vector made by a rule from a peer's answer).

## membrane's seat-tests/tests/host_loop.rs (membrane edits it when the pin moves)

`state()` stops skipping receipts: delete the `skip`/`clean` lines and compare `h.snapshot()` and `h.rows()` as they are, minus the `changed` map of each row (see above). `a_live_run_is_journalled_outside_only_and_replays_to_the_same_state` asserts the door's `listen_result` (`host:driver:listen`) and the two `respond_result` lines are in the journal; the same asserts hold in membrane's copy only if its `Http`/`Request` are not virtual there (the test does not load `door.c1f`, so they are not). A copy of the file, without the boot-pack test that needs membrane's `packs/boot.c1f`, runs in cliffvm as `cliffvm:tests/host_loop.rs`.

## Not done / open

- The refusal is not journalled (above): the operator's call.
- The writer name `host:driver:<verb>` is a proposal.
- No test runs the effects-ON replay (not a supported use).
- The time index and a past view read the lines; they are not built here.
