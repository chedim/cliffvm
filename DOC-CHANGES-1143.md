# Doc changes for the membrane agent (docs/cliffvm.md, docs/graph-link.md, docs/entity-api.md), #1143

cliffvm cannot edit those; apply them with the cliffvm commits named here.

## 1. The effect verbs leave the engine (cliffvm commit "drivers: Command, Channel, Cron, Fetch and SqlQuery verbs leave the engine")

Gone from `cliffvm:src/drivers.rs` `VERBS` (17 -> 6): `Command.run/stop`, `Channel.open/send/read/close`, `Cron.arm`, `Fetch.request`, `SqlQuery.run`.
Left: `Http.listen`, `Request.respond/verify/mint/stream/send/end` (inbound HTTP has no peer model) and `Store.run` (the seat's own store).
Also gone: modules `channel.rs`, `fetch.rs`, `sqldrv.rs`; the Boot facts `effect_workers`, `command_timeout_s`, `channel_max_open`, `channel_buffer_kb`
(plain default limits of removed code); `Store::effect_limited`, `arm_timer`/`fire_due`, `kill`, `sql_source`. The read builtins `read`, `listdir`, `stat`
and `sql(...)` (reads, not verbs) stay.

- docs/cliffvm.md: delete the "Verb signatures" example `VERB Command.run(...)` and use `VERB Store.run(...)`/`Request.send(...)`; the effect/receipt paragraph
  (l.92-113: `Command.run/stop`, `Fetch.request`, `SqlQuery.run`, worker slots, `Command.stop`, `timeout_s`, `command_timeout_s`, the Boot-facts table row
  `command_timeout_s`, `effect_workers`) keeps only `Store.run` and the HTTP verbs; delete the Channels paragraph (l.118); delete the `SqlSource` / `SqlQuery`
  section (l.266-281) and the Cron driver paragraph (`arm`, `arm_result`, `fire_due`, l.293-295: the pack's `Cron.fired` reaction now comes from the cron peer's
  graph); l.344-347 "An effect (`Command.run`, `SqlQuery.run`) is a native verb" names `Store.run`.
- docs/graph-link.md l.63 cites `drivers.rs:138 VERBS`, `:178 SqlQuery arm`, `fetch.rs:125`: those lines are gone; the paged-list receipt now belongs to
  the sql peer's `SqlQuery` entity (rows are read from it).
- docs/entity-api.md: in the table, the rows for `Command`, `Channel`, `Cron`, `Fetch`, `SqlQuery` are DONE in cliffvm (no verb left); `Http`/`Request` stay in
  cliffvm until a peer models inbound HTTP; `Store.run` stays (the seat's own store).
- Packs that still write these verbs (`proc.c1f`, `cron.c1f`, `sql.c1f`, `llm.c1f`, `embed.c1f`, `edit.c1f`...) must move to the peers' graphs
  (graphlink-os Process/Channel, graphlink-cron, graphlink-http Fetch, graphlink-sql SqlQuery) BEFORE the seat takes this cliffvm.

## 2. Foreign reads (cliffvm commit "tests: a read of another graph's entity ends with the owner's answer", tests/foreign_pending_1143.rs)

No engine change was needed for the FIRST read: a getter that returns null while a foreign value is `pending` is read again when the owner's answer arrives
(`Host::feed_val` marks the readers), and what depends on it (a setter, a door's `Request.reply` -> `respond`) runs then; with no answer the host's pending time
(`set_pending_s`, default 30 s) turns the read into `refused: timeout: ...`, and the same chain answers. The tests build the door's own `entity_read` chain
(`mc_r_spec`..`mc_r_text`, `reply` -> `respond`) and show it.
- membrane `door_tools.c1f` `mc_r_text`: the line `ELSE WHEN this.mc_r_meta == None and startswith(str(why(this.mc_r_meta)), 'pending'): 'pending: ... (ask again)'`
  and its comment ("Holding here deadlocked every goals:: read") can be replaced by `: None` (hold); the cliffvm tests show no deadlock in the engine. If the live seat
  still deadlocks with the hold, the cause is outside the engine's getter rules (the subscription notice, `peers.rs`), to be found with a peer test, not by a rule.
- docs/entity-api.md "Not built yet / Reads": the first read of another graph's entity needs no new mechanism (a getter that holds is re-read on arrival).
- What is NOT done (needs a design decision, see the report): the NAMED PROPS of `entity_read` print `name = null: pending: ...` at once when `wait` is 0 (a getter
  that turns a pending read into text is not held by the engine: `why(x)` is how a pack asks for the pending).

## 3. graphlink 0.3.1 (cliffvm commit "peers: graphlink 0.3.1; a version 2 link has no subscription")

`graphlink-*` 0.1.30 -> 0.3.1 in Cargo.toml; only `src/peers.rs` and `tests/peers_v2_1143.rs` change.
- docs/graph-link.md section 18 (the seat's peers): a v2 link has NO subscription. The seat as OWNER gives the peer everything its packs `EXPORT` when the peer joins
  (`Owner::join`, round 0), then each turn the exported entities whose props changed are committed as one round (`Owner::commit(t)`, `val`s then `end {t}`).
  The peer's `sub`/`unsub` are still read (kept for the `changes` feed and for v1 cells) but no longer drive what is sent. A peer's `Class` must therefore be `EXPORT`ed
  by a seat pack to be seen (tests/peers_v2_1143.rs `EXPORTS`).
- The seat as REPLICA keeps all the peer exports in the link's `Replica` (applied at each round's `end`) and gives the ENGINE only what it reads (`feed_val` on first read from
  the replica, then on each change); a node the engine reads that the peer's whole first round lacks is fed `Gone` (reads `absent`), no longer pending until timeout.
  A v1 link (cells, `sub`) is unchanged.
- The changes of the seat's exported entities are found by comparing each exported entity's props with the last turn's (as the subscribed ones were); cost O(exported entities) per turn.
  A cheaper detector (the host's change feed) is a follow-up, not done.

## 4. No default limits (operator 2026-12-23: a limit exists only when its owner sets it; unset = unlimited) and pending is not hidden

Default caps removed. Each is now an opt-in boot fact (`--fact`), unset = none:
`http_max_head` (was 64 KB), `http_max_body` (was 16 MB), `http_read_timeout_s` (was 10 s), `pending_s` (was 30 s: unset, a read of another graph waits for its owner),
`wal_limit_bytes` (was 8 MB: unset, the log is never folded by size), `journal_ram_max_bytes` (was 256 KB: unset, no elision), `warm_rows` (was 1000: unset, all rows).
`peers.rs`: the `changes` page is no longer cut to 128 rows, `new` is no longer clipped to 240 chars, signals are no longer 64 per turn.
Update docs/cliffvm.md "Boot facts" table (add these, remove the defaults, `command_timeout_s`, `effect_workers`, channel facts) and every sentence that names 30 s, 64 KB, 16 MB, 10 s.
Kept (the owner approved it, or its removal crashes the process): eval step budget 100000 (`MEMBRANE_EVAL_BUDGET`), eval time 10 ms, nesting 64, eval depth 256, vector 8192, rebuild passes 16, fault retries 8.

**A getter cannot hide a pending read.** An evaluation that read another graph's entity (a property, `meta(...)`, `instances('ns::Class')`) which is still pending, and returned a non-null value, reads
null with the reason `pending` instead (vm.rs `Traced::settle`). So `why(x)` of a pending read no longer shows as text in a getter: it is pending. Consequences for membrane:
- `door_tools.c1f` `mc_r_text` can drop its `'pending: ... ask again'` line: a named-props `entity_read` waits until the owner's values are in (tests/foreign_pending_1143.rs).
- Any pack getter that tested `why(x)` for pending text, or used `foreign or 'fallback'`, now reads null until the owner answers. entity_reasons test: `why(foreign).cls` is null while pending.
- docs/cliffvm.md "Dirty-marked getters": the line "a plain `lazy getter` ... gets `pending` every other time" is replaced by this rule; docs/entity-api.md "Not built yet / Reads" is built.

## 5. 0.7.1: a read of `eid`/`cls` of a peer's entity is answered (the door's `entity_write` of a foreign entity)

`${spec}['eid']` (and `cls`, `position`, `updated`, `touched`, `pinned`) of an entity another graph owns is now a read the owner answers, like any other: the entity there (live), or absent. Before, no read of a special prop was ever noticed, so on a v2 link `Request.mc_w_id` of `entity_write {spec:'os::Process:x'}` stayed `pending` for ever, the write was never made and the door held behind it. A prop the entity has not published still reads `pending` until the owner publishes it (or the owner's `pending_s`, if set).
Not changed: `run_cliff`'s `eval` runs once in a setter (`cl_start`); a read in it of a foreign entity not yet held reads `pending` that one time (the second call answers). A pack that wants the owner's answer reads it in a getter, as `mc_write` does.

## 6. 0.7.2: a peer that exports nothing yet (fs with no file attached)

On a v2 link a read of an entity is `pending` until the owner's first round ends. A peer with nothing to show sent no round, so every read of it (`fs::File:x` `exists`, `eid`) stayed pending for ever and the door held. graphlink-core `Owner::join` and graphlink-shm `Side::new` now end the first round even when empty (graphlink 0.3.3 after 0.3.2; peers must be rebuilt with it): a read of a file not attached then says `absent: fs::File:x does not exist`. cliffvm needs no change for it; its test `the_fs_peer_answers_a_read_and_a_write_of_a_file_it_has_not_attached` (set `GRAPHLINK_FS` to the peer binary) holds it.

## 7. 0.7.3: a list or a dict made from a read that waits is made

Rule of section 4 refined: a SCALAR made of a pending foreign read is pending (text, `or 0`, arithmetic cannot hide it); a LIST or DICT is made, and the pending read is a pending null inside it. Before, `LlmRequest.answer` (llm_peer.c1f: `{'text':..., 'tool_calls': ${reply}['tool_calls'], 'error': ...}`) stayed pending for ever whenever the model published no `tool_calls`/`error`, so the chat never got its answer (the model had answered). A version 1 link also answers a read of `eid`/`cls` of a node that exists (`follow`), and asks the peer for it. Tested with the real membrama program's turn code and a stub generator on a version 1 link against a scratch seat; the unit test is `a_structure_with_a_pending_part_is_made_...` in tests/peers_v2_1143.rs.
Known, a peer fact not an engine one: a version 1 peer built on graphlink 0.1 never says a node it does not have is absent (no entity cell), so a read of one (a `Reply` not yet published, a file not made) waits for the owner for ever (no `pending_s`); only a version 2 peer ends its first round and answers absent.

## 8. 0.7.4: the activity window, `Activity:main`

A read-only entity `Activity:main` (class `Activity`, RESIDENT; the host births it only when a pack declares `RESIDENT Activity`, as the membrane pack `activity` does) tells which entity's getter was recomputed and which entity's setter fired, per (kind, entity, property), in its own 1 second window (`ACT_WINDOW_S`, the operator's choice; `Stats:eval` keeps its 10 s). Getters only: `rows` (the busiest keys, most runs first, at most 200), `other` (the runs and time of every key not in `rows`: the true totals), `total_calls`, `at`, `window_s`. A cache hit is not counted. It PAUSES when nothing reads it: counting and publishing stop 5 s (`ACT_HOLD_S`) after the last read of its data props (`rows`, `other`, totals); a read of its identity (`eid`, `cls`, `parents`) is not a consumer. The bounds (the table of 1024 keys, the 200 published rows, the 5 s) are proposals, not approved. Nothing else changes: a seat whose packs do not declare `RESIDENT Activity` runs as on 0.7.3. docs/cliffvm.md of the membrane repository: the section "Activity" says what the code does since this release (drop its "NEEDS THE CLIFFVM RELEASE AFTER 0.7.3" line).

## 9. 0.7.5: `exp(x)`

The natural exponential, next to `log(x)`: the f64 exp rounded to f32 (two devices whose math libraries differ in the last bits of an f64 agree). An Error with its reason on anything that is not an
Int or a Float (`exp('e')`, `exp(True)`, `exp([1])`) and on a result that is not a finite f32 (`exp(89)` and above: "the result is too large"; the engine takes no inf and no NaN); a very negative x
(`exp(-104)` and below) is 0.0; a null gives a null. One step. Typed `Float`. Reserved. Tests: `cliffvm:tests/exp_1143.rs`. First use: the voice head's softmax
(`membrane/packs/voice_presence.c1f`).

## 10. 0.7.6: a read refused before its link came up is pending again once the link is up

A read of another namespace's entity made while no link to that namespace is up is refused (`refused: <ns> is not connected`) so that nothing waits for ever. Until 0.7.5 that refusal stayed after the link came
up for every entity the owner did not answer for (a node a restarted peer no longer has, a read made while the peer was still starting), while `Vm:<ns>.link` said `up`. Now, when the link is up, the seat's own
refusal is dropped: the read is pending again (the owner may publish it) and its readers run (`Fields::unrefuse`, called from `Host::refuse_unlinked_reads`). The owner's own refusal (`Refused` with another text) is
left alone. Tests: `cliffvm:tests/foreign_read_1143.rs`, `a_read_refused_before_the_link_came_up_is_pending_again_once_it_is_up_not_refused_for_ever`. Nothing for the docs of the membrane repository.

## 11. 0.8.0: protocol v1 is gone; every peer link is protocol v2 (events), graphlink 0.4.0

The seat's peer link speaks protocol v2 only. The cell tables (`/gl-<name>-sc`, `/gl-<name>-pc`), slot reclaiming, the spill of a big value, and the v1 `follow`/`publish` are removed with the peers' v1 fallbacks; the seat makes the control rings `/gl-<name>-ctl` and nothing else.
Every `peers` entry and every `routes` entry says `v2: {queue_bytes, window, reassembly_bytes, stall_s}` (the owner's numbers: required, no defaults) in place of `slots`, `key_cap`, `val_cap`, `spins`, `depth`; an entry without `v2` is an error that names the peer.
The bridge a route starts gets `--queue-bytes --window --stall-s --reassembly-bytes` and no table flags. A peer that speaks only 1 fails the hello and never shows as `up`. Tests: `cliffvm:tests/peers_v2_1143.rs`
(`a_peer_that_speaks_only_version_1_is_refused`, `an_entry_without_v2_is_an_error_that_names_it`), `cliffvm:tests/peers_grants_1143.rs`; the v1 tests (reclaim, spill, scale) are gone.
For the docs of the membrane repository: `docs/graph-link.md` section 18 loses the cell table, `slots`/`key_cap`/`val_cap`/`spins`/`depth` and the v1 fallback, and names the `v2` object of an entry.

## The link publishes the news: a change log, one cursor per link (cliffvm `src/changelog.rs`, `src/peers.rs`), #1143

docs/graph-link.md (the section on the seat as the owner of a v2 link) says what the code does now:

- The engine keeps ONE numbered change log of the entities whose properties changed (a birth or load, a write that changes a value, a removal, a class set, a port value given or withdrawn); a write of the value an entity already holds is not logged.
  The empty id is the entry for "the set of exported classes may have changed" (a pack was loaded or dropped).
- Every v2 link is a READER with its own cursor: on its first turn it opens the reader, is given the whole exported state once (`Owner::join`), and from then on a turn reads the entries after its cursor and publishes those entities, in id order,
  one `val` each (an entity written many times in a turn is one `val`). A turn with nothing written reads no entity (`Host::entity_props` is not called) and no link holds a copy of an entity: it holds the ids it has shown the peer (to tell `gone`).
- An entry is dropped only when every reader has read it (unbounded until read: no size cap, so a burst of any size loses nothing). With no reader open nothing is logged. A link that ends closes its reader
  (a reconnect or a dropped link is a NEW run: a fresh reader, and the peer is replayed the whole state as before, so there is no cursor to resume and no log trimmed past it).
- An entity read back from its stored row after an eviction is not a change (nothing is logged, and a stored entity that is not loaded is not read for a link). The revision on the wire is shared: the number of changes the entity had while a reader was open, from 1.
- The journal (`c_journal`) cannot be this log: it holds the OUTSIDE writes only, not what setters and getters wrote; and `Core::changes` (the authored feed, a ring of 4096) is for the mind's window, it drops the oldest and leaves out getter values the link publishes.
- Not logged, by design: the transient value a setter's keyed/appended write holds while its handler runs (`fields.rs`); the entity's final value is.

## A constructor from values: `<entity> = make(cls, props)` (cliffvm `src/expr.rs` `parse_ctor`, `src/vm.rs` `eval_ctor`), #1143

docs/cliffvm.md (the section on constructors) adds one form beside `<entity> = Class(name: value, ...)`:

- `<entity> = make(cls, props)`: `cls` is a TEXT (the class name, as `Class` is written in the static form) and `props` a DICT; both are values read at run time (`make(this.cls, this.props)`). It is the SAME constructor, not a second one:
  the class owner rule (a class no pack owns is refused unless the writer is privileged), the one `{cls, props}` birth to the owner of another namespace's entity, the local construction of a seat class, idempotence, a null value not stored, and the receipts are those of the static form.
- Refused with a reason, nothing made: `cls` not a non-empty text, `props` not a dict, an Error value in either. `make` with other than two arguments is an error when the pack loads. `make(...)` is only the right of `<entity> = ...`: anywhere else it is not a function.
- The class is NOT derived from the eid (`os::Process:x`): a target under another prefix is already stamped `parents: ['cls:<cls>']`, so the class is always the one written.
- Tests: `cliffvm:tests/constructors_1143.rs` (`a_seat_class_is_born_from_a_text_and_a_dict` and its neighbours), `cliffvm:tests/foreign_write_1143.rs` (`a_birth_from_values_goes_to_the_owner_as_one_write_with_every_property`).

## A ranged file read: `read(path, from, len)` and `bytes(text)` (cliffvm `src/drivers.rs` `read_range`, `src/vm.rs` `fs_request`, `src/expr.rs`), #1143

docs/cliffvm.md (where `File:` reads are told), docs/c1f-stdlib.md (the host functions) and the help page `c1f.md` say what the code does now:

- `read(path)` is unchanged: the whole file as text. `read(path, from)` and `read(path, from, len)` read a RANGE, still asked like a query (the field reads the pending null until the answer lands, the disk is never waited for):
  `from` is a byte offset (a negative one counts from the end of the file; before the start it is the start), `len` a number of bytes (absent or None: to the end of the file; a negative one is an error). Only the range is read from the disk, so a file of any size can be read piece by piece.
- A range past the end is the empty text. A character the range cuts, at its start or its end, is DROPPED (never replaced), so a reader that goes on from the byte after the last whole line it took never meets half a character.
- Each range is its own read (the key holds the path, `from` and `len`): two ranges of one file are two answers.
- `bytes(text)`: the number of UTF-8 bytes of a text (`len` counts characters), the number a reader adds to its offset.
- Tests: `cliffvm:tests/drivers_fs_proc.rs` (`a_range_of_a_file_is_read_by_byte_offset_and_length`, `a_negative_offset_counts_from_the_end`, `a_range_past_the_end_or_of_no_length_is_the_empty_text`, `a_character_cut_by_the_range_is_dropped_not_replaced`, `a_whole_file_read_is_unchanged_and_bytes_counts_utf8`).

## 5. The vector index (cliffvm commit "vecstore: near over a graph index, opt-in")

docs/cliffvm.md, the MAPPED paragraph: add that `near` is the exact scan of every row (cost linear in the class), unless the owner sets the four boot facts
`vector_index_from`, `vector_index_m`, `vector_index_ef_build`, `vector_index_ef` (all four or none; no default: the numbers are proposals awaiting the operator).
A class of at least `vector_index_from` vectors is then answered from an in-RAM HNSW graph (approximate: `tests/vecindex_1143.rs` prints the recall against the scan); smaller classes keep the exact scan.
Nothing on disk changes. Add the four facts to the Boot facts table.

## Cost visible by default: `Stats:eval` is already always on; the getter budget `Stats:over` (cliffvm `src/stats.rs`, `src/cli.rs`), #1143

- `Stats:eval` (the top spenders by (kind, class, prop, pack): calls, self ms) is ALREADY a standing entity: on by default (`--fact eval_stats=false` turns it off), its cost measured at about 125 ns per evaluation
  (`overhead_report`, `cliffvm:tests/eval_stats_1143.rs`); nothing to flip. docs/cliffvm.md "Eval accounting" keeps saying so.
- NEW, owner-set, unset = off: the boot fact `eval_budget_ms` (a number of milliseconds). The window is the one the owner already sets, `eval_stats_window_s`. At the end of every window, each GETTER key whose total self time in
  that window passed the budget is named on the entity `Stats:over` (class `Stats`, declared by the pack `stats` like `Stats:eval`, born by the host only when the budget is set; written by `host:stats`, heard, not journalled):
  `rows` (`[{class, prop, pack, kind, calls, ms}]`, the keys over the budget, the most ms first; `[]` when none), `budget_ms`, `window_s`, `at`. A window with no key over writes `rows = []`, so the entity says the last window was clean.
  Setters are counted in `Stats:eval` but have no budget (the budget is for getters, a setter's time is its reaction's work). Test: `cliffvm:tests/stats_over_1143.rs`.

## `on-load`: a setter that also hears the first value of a getter after a load (cliffvm `src/syntax.rs`, `src/fields.rs` `emit_getter`), #1143

What the engine does, measured (`cliffvm:tests/setter_on_load_1143.rs`): an `on-setter` on a getter fires when the getter's value CHANGES. An entity born while the engine runs (`Host::born`, a setter's constructor) already fires it for the
first value when its WHEN holds. An entity LOADED from the store (a restart, a return from eviction) does not: the first value a getter gets after a load is not a change (the row held it), so no setter hears it. That is by design
(a restore runs no setter: `cron-boot`, every `Boot.started` effect would otherwise run again) and it is why the embed queue's `embed-gone` never fired for a queue made from the store (`embed.c1f`, membrane 066fd836).
The default is NOT changed (every restart would re-run every setter whose WHEN holds). The opt-in is the setter's own header:

- `<Class>.<prop> on-load <name>:` is an `on-setter` that ALSO runs once for the first value its getter takes after the entity is loaded (restart or return from eviction) when its WHEN holds. After that it is a plain `on-setter`.
  The other setters on the property stay quiet at a load. `on-load` belongs on a getter's property (a property that is stored, not computed, has no "first value after a load"; the setter then is an ordinary one).
- docs/cliffvm.md (setters) and docs/c1f-stdlib.md (the header forms) add the line; `embed.c1f` can then declare `EmbedQueue.gone on-load embed-gone:` and drop the `FOR a IN ... gone` seed in `embed-seed`.

## `instances`, `ordered`, `by_value`, `count_by` over entities the engine EVICTED (cliffvm `src/vm.rs` `Core::evicted`, `native_call`), #1143

docs/cliffvm.md (LAZY LOAD, the `instances` paragraph) says "for a LAZY class only the entities that are LOADED". That was also true of an entity the memory policy had taken out (Eager unload): the pack could not tell why a class listed fewer
entities than the store holds (membrane `ChatView.msgs = ordered('Chat','at',True,200)` answered 0 rows while the messages were evicted). What the engine does now:
- An entity the engine UNLOADS (`Core::unload`) is remembered with its class and `parents` in `Core::evicted` until it loads again (a reference, a write, a read of it) or is deleted. `instances('<Class>')` (and so `ordered`, `by_value`,
  `count_by`, the `MVia::Class` reads) lists the loaded entities AND the evicted ones whose eid class, or a kind in the `parents` they had, is `<Class>`. A read of a property of an evicted one is the lazy load that exists already (the getter
  is evaluated again once the row is back), so `ordered('Chat', 'at', True, 200)` ends with the right 200: it loads the rows of the class it must compare, which the policy may evict again (a cost, not a wrong answer).
- NOT changed: a stored entity that was never loaded in this run (a lazy class nobody referenced) is still listed only once loaded: nothing is known of its kinds without reading its row (`Core::unloaded` holds the eid class only);
  declare the class RESIDENT or ask the store (`sql(...)`) for it. The root `instances('Entity')` stays the LOADED entities (the policy picks its coldest from it).
- Tests: `cliffvm:tests/evicted_instances_1143.rs`.

## A hang reports itself: `round_budget_s` and `GET /global/busy` (cliffvm `src/stats.rs`, `src/http.rs`, `src/cli.rs`), #1143

What the door does when the engine thread is saturated (measured by reading the code, `cliffvm:tests/round_busy_1143.rs` shows the new path): the door's connection threads accept, read the request and verify the token on their own, then hand the
`Request:<n>` to the engine thread through the inbound queue; the ANSWER is a pack's getter, so while one round runs nothing is answered (`/global/health` too: its getter waits its turn). There was no read-only path that does not need the engine.
- The boot fact `round_budget_s` (the owner's number of seconds, unset = off) starts ONE watcher thread. While a round runs longer than that, the watcher keeps what is running: the innermost getter or setter that is open
  (`kind Class.prop eid`) and for how long. The accounting keeps a stack of the open evaluations only while the budget is set (unset: the accounting is exactly as before).
- `GET /global/busy` is answered BY THE DOOR'S CONNECTION THREAD (after the same token check as any request, never the engine): `{running, round_s, key, budget_s, last}` where `running` is whether a round is open now, `round_s` its age,
  `key` the innermost open evaluation, `last` the longest round that passed the budget since the start (`{key, round_s}`) or null. With no budget set the route is not the door's: the request goes to the engine like any other.
- Tests: `cliffvm:tests/round_busy_1143.rs`.

## A replica carries its owner's class list (cliffvm `src/fields.rs` `link_round`, `step`), #1143

The class set of an entity is the same on every peer. An entity another namespace owns (a replica) holds its owner's class list, the property `parents` (nearest class first, `Entity` implicitly last; an entity whose owner stored none is the list [its eid class]), like any value the owner publishes. Only the LIST is shared: no getter or setter of those classes runs on a replica.

- docs/cliffvm.md, "An entity of several classes: the class list": add that a replica has the owner's list: the subscription of every foreign entity a getter holds also names its `parents` (so `link_keys` and a peer's `asked` carry it; a reader of one value, or `instances('<Class>')`, need not read `parents` itself), and a change of the list wakes what reads it (`x is Class`, `meta`) and what lists a class the replica gained or lost (`instances`). Test: `cliffvm:tests/replica_classes_1143.rs`.
- docs/graph-link.md, "A replica is inert" (section 2, 15b): the replica's class list is the one thing of its classes it holds; the owner publishes it as the property `parents`.
## Getters and setters EXPOSED as entities: `Getter:<Class>:<prop>`, `Setter:<Class>:<prop>:<name>` (cliffvm `src/vm.rs` `Core::defs`, `src/fields.rs` `compose`, `src/expr.rs` `Node::classes`), #1143

docs/cliffvm.md, new section after "Storage modes" (and a line in the `instances` paragraph and in `meta`):

> **Definitions exposed as entities** (#1143). A getter or a setter a loaded pack defines is also readable as an entity, so a c1f getter can follow what a definition reads, names and writes without scanning pack text (BabyCode's lenses "Uses" and "Used by"). Nothing moves: the definitions stay in the engine's tables (`Getter`, `OnSet`), nothing is stored, journalled or made an entity in the graph; the engine EXPOSES them, as read-only views over those tables. The table of views is rebuilt where the pack set changes (a pack loaded, replaced, unloaded: `compose`), and what read a view is recomputed then.
> - Ids: `Getter:<Class>:<prop>` and `Setter:<Class>:<prop>:<name>` (and `:<key>` for a keyed `Class.prop[key]` setter). Colons, because a `.` in an entity literal reads a property (`Getter:X.y` would be the property `y` of `Getter:X`). The class of the entity is `Getter` / `Setter`.
> - `Getter` props: `cls`, `prop`, `pack` (the layer that supplies it, the top one), `layers` (the packs that define it, top first; one name when it has one layer: where several layers define a getter the entity shows the COMPOSED definition), `lazy`, `cached` (bools), `expr` (the expression text the engine runs, the layers' arms folded as the engine folds them), `reads` (the property names it reads, from the same static read graph the type inference uses, sorted, no duplicates), `classes` (the class names its expression names: constructors `Class(...)`, `x is Class`, `match (a:Class)` labels, an entity literal `Class:id`, and the class given as the first text argument of `instances`, `ordered`, `by_value`, `count_by`; sorted, no duplicates). A definition whose expression does not parse has `reads` and `classes` null.
> - `Setter` props: `cls`, `prop` (the trigger: the property whose write fires it), `name`, `pack`, `kind` (`on-setter`, `on-write`, `on-append`, `on-load`), `writes` (the property names its body assigns, every branch, sorted), `creates` (the classes it constructs with `<entity> = Class(...)`).
> - `instances('Getter')` and `instances('Setter')` list them (in id order); `${'Getter:X:y'}.reads`, an entity literal `Getter:X:y.reads` and `meta('Getter:X:y')` read them like any entity; an id of no definition reads `Absent`. A getter that reads one is recomputed when the packs change what it shows. They are not in `instances('Entity')` (that lists the loaded entities).
> - Read-only: a setter's write to one is refused with a receipt (`refused: Getter:X:y is a definition the engine exposes as an entity (read-only): change the pack that defines it`), an outside write is dropped and not journalled. Nothing is born by a write, so a write cannot make a second one.
> - Proposals awaiting the operator: see the report (the id scheme, the prop names, `classes` counting the text argument of `instances`/`ordered`, `writes` as bare property names, `creates`, no per-layer arms list).

Tests: `cliffvm:tests/member_entities_1143.rs`.

Not built, an open decision: `doc` (the `--` comment lines directly above a definition). The loader drops comments (`syntax.rs` `strip_comment`, before any line is read) and `Getter` / `OnSet` keep none, so no `doc` prop exists; building it means the loader keeping the comment lines it already skips (a `doc: String` on `Getter` and `OnSet`, filled from the contiguous `--` lines above the header). Not documented as a prop until the operator decides.

## `doc` on the exposed definitions (cliffvm `src/syntax.rs` `doc_above`, `Getter.doc`, `OnSet.doc`), #1143

The paragraph above gains: `Getter` and `Setter` have `doc`: the contiguous whole-line `--` comment lines directly above the definition's header line, each without the `--` and one following space, joined by newlines; `""` when there are none. A blank line (or any other line) between the comment and the header detaches it. A getter written as several arms (`WHEN` lines, or layers) shows the comment of its first arm that has one, the top layer's first. A trailing comment on the header line is not a doc. The comment is read from the pack text where the definition is parsed (no second parser: the line number the parser already holds).

## What lists a class recalculates for EVERY class of an entity that arrives, is born, is removed or changes its class list (cliffvm `src/fields.rs` `mark_class_reads_of`, `mark_class_reads_named`), #1143

An entity made as `Chat:...` and built as `ChatMessage(...)` (the eid names Chat; the kind ChatMessage is in its `parents`, `cls:chat`, `cls:chatmessage`) was not listed by a CACHED getter that lists the kind (`instances('ChatMessage')`) until something else dirtied the getter: a birth, an arrival and a removal marked only the class the eid names, and a `parents` write marked the class reads only on a replica. A getter that listed the kind stayed at its old value, the same expression read fresh was right (membrane `IdeBoard.needs`). Now a birth, an arrival (`arrive`, `complete_arrivals`), a removal and every `parents` write (a replica's or a local entity's: gained and lost kinds) mark the class reads of each class in the class list, matched without case (a `parents` entry is lower-cased).

- docs/cliffvm.md, "An entity of several classes: the class list": add that `instances('<Class>')` lists a member by any class of its class list and recalculates when a member arrives, is born, is removed or gains or loses the class, however the entity was made (the door's birth, a constructor whose eid names another class, a later `parents` write). Test: `cliffvm:tests/instances_dirty_1143.rs`.

## Doc changes for the membrane agent (docs/cliffvm.md, docs/time.md), #1143: `time(...)`, `ref(...)`, `ref of <type>`

cliffvm cannot edit those; apply them with the cliffvm commits named here. The spellings `time`, `ref(<property>)` and `ref of <type>` are APPROVED (operator 12-27). The conversion grammar of `time(<text>)` is the operator's to extend.

### `ref(<property path>)` and `ref of <type>`: one concept, two sides (built-in list, declaration types)

A REFERENCE is a value that names a property, entity + property, without reading it.
- **Calling side, `ref(<path>)`**: a special form. The path (`this.beats`, `x.big`, `Chat:1.state`) is never evaluated as a value: only the entity before the last dot is. It yields a reference value. `ref(a + b)`, `ref(3)`, `ref(this)` are refused: an error with the reason `ref needs a property path`.
  Making a reference does not read the property: a getter that only builds `ref(this.p)` does not depend on `p`.
- **Consuming side, `ref of <type>`**: the declared type of an argument or property that takes a reference to a property holding that `<type>`; spelled like `list of <type>` (`text`, `number`, `bool`, `object`, `list of ..`, a class). It parses and prints in verb signatures and `PROP` declarations.
  **A stored reference is TEXT: `Entity:id.prop`** (operator 12-27): the entity id as the engine writes it, a dot, the property name. A property declared `ref of <type>` holds one: it reads back as a reference value (so `time(this.link)` is the change time of what it points at), and the store and the journal keep the text.
  - **What is accepted.** A write (an outside one, a setter's) of that text, or of a `ref(...)` value (which is written as that text), when the text splits as below. Otherwise the write is refused, with a receipt that says why.
  - **How a text splits.** The property is what follows the LAST dot, and it must be a name (letters, digits, `_`; it may not start with a digit). The entity is everything before it and must have the form of an id: a class, a colon, a rest (`Box:a`; a foreign `ns::Box:a` too). So an id that contains a dot is read right (`Peer:host.local.n` is the entity `Peer:host.local`, property `n`); an id with colons is read right (the property cannot hold a colon).
    Refused, with a reason: no dot, an empty property, an empty or id-less entity part (`.n`, `nocolon.n`), a property that is not a name (`Box:a.b:c`: a colon after the last dot, `Box:1.5`: a property that starts with a digit, which is a number with a dot, not a property: write `Box:1.5.n`). The engine does not escape: a property whose name contains a dot cannot be referenced.
  - **The declared `<type>` is checked** when the entity it points at is loaded and the property holds a value: that value must fit `<type>` (the rule of a typed `PROP`); a mismatch is refused, naming both. A target that is not loaded, a property with no value yet and a getter's value not computed yet are accepted: the type is not checked against a declaration on the target, only against its current value. Existence is not required.
  - An UNDECLARED property that is written a `ref(...)` value holds the text and reads back as text.
  - Tests: `cliffvm:tests/ref_stored_1143.rs` (accepted forms, the refusals, a type mismatch, a getter reading it, a restart and a replay of the journal).
- Reading a reference's value is not built.

### `time(...)`: dispatches on the TYPE of its argument (built-in list)

- **`time()`**: the current time in the view being read, epoch seconds: the evaluation's clock (the host's injected clock today; a seek will move it). `clock` stays as it is and gives the same value; it is not retired (the engine binds it by name in seven evaluation paths and the packs and timers read it).
- **`time(<reference>)`**, `time(ref(this.beats))`: the epoch time the property last CHANGED, for a stored property and for a getter's value. The value is not read and the getter does not depend on it: it depends on the property's change time and computes again when the value changes (not for a write of the same value).
  `this.beats` alone is its VALUE, not a reference: `time(this.beats)` is `time` of a value (a number or a text, below).
  A write of the same value is no change (it moves neither this time nor `updated`); a clear (a write of null) is a change; the first value (a birth's, a getter's first) is a change at that round's time. While the property never had a value it is a null with the reason `Absent:<eid>.<prop> has never had a value`.
  Times are the ROUND's: an outside write's own time, and every derived write of that round takes it, so a replay (which applies the journal's times) ends with the same times (the same rule as `updated`).
  A STORED property's time is kept in its row (`body.changed`, `{prop: time}`, written with the row in the same transaction) and survives a restart and an eviction. A GETTER's value is never stored, so its time is RAM: it starts again when the entity loads (a restart, or an eviction and reload) with the time of the round that computes it first;
  within one run, and in a replay of the journal, it is the time of its last flip. A row an older seat wrote has no `changed`: its properties read as never changed until they change.
- **`time(<number>)`**: **MILLISECONDS relative to now**: positive adds, negative subtracts. `time(-5000)` is five seconds ago, `time(60000)` is a minute from now. The result is epoch SECONDS as a float, like every other time in the engine: the argument is in ms, the result in s.
- **`time(<text>)`**: a time string, in the seat's LOCAL zone. The grammar is small (the operator's to extend); anything else is refused with a reason that names what is accepted:
  - `now`;
  - a duration relative to now: an optional sign, a number, a unit `s`, `m`, `h` or `d`: `-5s`, `+10m`, `4h` (unsigned is the same as `+`), `2d`;
  - an ISO date and time, `2026-12-27T14:30:00` or `2026-12-27 14:30` (seconds optional), or a date alone, `2026-12-27` (local midnight). No zone suffix: the zone is the seat's.
- A getter that calls `time()`, `time(<number>)` or `time(<text>)` reads now, and is computed again at every tick as one that reads `clock`; `time(ref(...))` does not.
- docs/cliffvm.md l.200 `updated` paragraph: add "(per property: `time(ref(<entity>.<prop>))`)". `updated` and `touched` are unchanged.
- docs/time.md, "Schedule on a definition": the anchor "a property's last write" is `time(ref(<entity>.<prop>))`; a getter's flip is the same call on the getter (`time(ref(this.big))`). The offset itself is not built. Not built: `after`, `before`, `at`.
- The hand-made stamps packs write (`reply_at`, `seen_at`, `last_input_at`, `done_at`) can be replaced by `time(ref(<entity>.<prop>))`; no pack is changed here.
- Tests: `cliffvm:tests/prop_time_1143.rs`, `cliffvm:tests/ref_kind_1143.rs`.

Journal: NO format change. Old journals read as before; the new `changed` key of a stored row is optional and ignored by older readers of the row.
Cost: one `(prop -> f64)` entry per property in RAM (`Core::changed`), 93 bytes measured per property (50,000 entities x 5 properties: 22.9 MB on top of 74.8 MB for the entities); one hash insert per value change in `Core::hear`
(500,000 writes through `hear` took 287 ms in all, release build; the extra insert was not timed alone: no baseline run). The marking of a change time per write is one flag test until some getter calls `time(ref)`.
A stored row grows by `"changed": {prop: time}` (about 20 bytes per property).

## Doc changes for the membrane agent (docs/cliffvm.md, docs/time.md), #1143: the schedule line of a getter or a setter

cliffvm cannot edit those; apply them with the cliffvm commits named here. The design is the operator's (12-27); what is NOT approved is listed under "Flagged". Not built, as asked: reading the past, `seek`, `after`/`before`/`at`, the langolier, the model's wake, `ELSE` enforcement.

### What it is

A getter or a setter definition may END with one optional schedule line, part of the definition's own text. Without one it never runs on a clock (as before).

```
Note.late getter:
  this.n > 5
  offset 4s after time(ref(Boot:main.started))

Note.nudge on-setter nudge:
  ALWAYS:
    this.n = (this.n or 0) + 1
  every 1h
```

| line | meaning |
|---|---|
| `offset <duration> after <anchor>` | armed for anchor + duration, once (a getter or a setter) |
| `offset <duration> before <anchor>` | refused when the text is read. Getter: `reading the past is not built yet`. Setter: `a setter cannot act in the past` |
| `every <duration>` | recurring, a grid of the duration, anchored on the start of its first arming (a seat start, a birth, a rewrite) |
| `every <cron string>` | the calendar form, through the builtin `cron_next` (below): armed for the next matching second, again after each fire |

- `<duration>` is `<n><unit>`: `n` a whole number (`offset`: 0 or more; `every`: above 0), unit `s`, `m`, `h` or `d` (the grammar of `time(<text>)` and of the Future pack).
- `<anchor>` is a TIME EXPRESSION: any expression that gives epoch seconds (`time(ref(Boot:main.started))`, `time('2026-12-28 09:00')`, `min(a, b + 4)`). It is evaluated per entity (`this` is the entity). No boolean operators on offsets.
- The schedule line must be the LAST line of the definition and there is at most one; a body line after it is refused (`the schedule line ends the definition`).

### How the text is read, and where the line lives

Grounded in `cliffvm:src/syntax.rs` (`parse_pack_in`): a pack is read line by line. A getter is `<Class>.<prop> getter:` plus its expression on the header line or on the indented lines under it (locals, the value, `WHEN` arms); a setter is `<Class>.<prop> on-setter <name>:` plus indented `WHEN`/`ELSE`/`ALWAYS` branches of `target.prop = expr` lines. The result is `Getter {cls, prop, expr, ...}` and `OnSet {name, cls, prop, when, writes, els, ...}` in `cliffvm:src/fields.rs`; `compose` stacks the layers (a getter's arms of every layer form one expression; a setter of the same class, property and name in a higher layer replaces the one below).

The existing grammar CAN take a trailing line, with no change to what it reads today: an indented line that begins with `offset <digit>` or `every <digit>` / `every @` is not an expression (two names side by side), not a local (`name = expr`) and not a write, so it is unambiguous in a getter body and in a setter body. It is recognised before those readings and stored on the definition (`Getter.sched`, `OnSet.sched`, a `Sched` value); `print` writes it back (`parse(print(s)) == s`). In a multi-arm getter the line goes after the last arm and belongs to the whole definition (the field); of several layers the TOP layer's line is the one in force (the layer that supplies the arms' first match supplies the clock, a layer without a line does not remove the one below).
So the chosen form is: the last indented line of the body, `offset <duration> after <anchor>`, `offset <duration> before <anchor>` or `every <duration>`. No new header, no new block.

### How it arms, how it runs

- **A planner per definition, a getter.** `compose` adds, for each scheduled definition on class `C` named `k` (the getter's property, or the setter's name with `-` as `_`), one hidden getter `C.armed_<k>`: for `offset ... after` its expression is `(<anchor>) + <seconds>`, so its value is the epoch second the definition is armed for; for `every` it is the schedule text (a constant that changes when the line is rewritten). It is an ordinary getter: the engine's own read tracking makes it recompute when, and only when, something the anchor read changes. That is how an anchor that MOVES re-arms the definition (as the Future pack's `at` does), how a rewrite re-arms it (the planner's text changes, so it is computed again for every instance) and how a removal disarms it (the planner is gone; its timers are dropped). An anchor that has no time is a null with a reason, so the planner is a null with that reason (`why(this.armed_<k>)`) and the definition is UNARMED.
- **The armed time is RAM.** One entry per (entity, definition) in `Fields::timers` (a sorted set of `(epoch second, entity, planner)`) and one in its index; nothing is stored. It is re-derived at every load: the planner is computed again when the pack loads and the entity is born or read from the store, so a seat start arms every scheduled definition from its text.
- **No polling.** The planner reads no clock (the engine's `clock` input, `CLOCK`, is not marked for it: it is not a clock reader and it does not recompute per tick). The one wake is `Fields::take_due(now)`: the smallest entry of the sorted set, an O(1) look when nothing is due. `Host::wake_due` is called by `Host::tick` and by every turn of `Host::run` (every 50 ms): the loop wakes at the chosen time, not on a getter's recompute. `Host::next_wake()` names the next armed second.
- **A fire is an outside write, so it is journalled.** When the time comes the host writes `fired_<k> = <the armed second>` to the entity (writer `schedule`) like any outside write: stored, journalled, replayable. The write itself is what the engine reacts to: for a getter it marks the getter dirty and the round re-evaluates it; for a setter it runs that setter once (its branches chosen as for a write of its property; `this.<prop>` is what the entity holds). A one-shot is never armed again for a second that is at or below its `fired_<k>`: that is how a restart knows it already ran. A recurring definition is armed again for the next second of its grid after the fire (a late wake skips the slots it missed; no catch-up).
- **Restart.** At a seat start (`Host::rebuild`) a one-shot whose armed second has passed and that never fired FAILS with the reason `its time passed while the seat was down`: a getter's property reads as an Error with that reason (`failed`), a setter leaves its receipt (`refused`) on the entity; nothing is run. A recurring one is armed for its next second. A stored entity of a class that has a scheduled definition is loaded at the start (`Host::rebuild`) so that every one is armed from its text; a class that is not RESIDENT and has none of that is as lazy as before. A one-shot whose anchor moves later re-arms and, because it is later than its `fired_<k>`, may run again.
- **Replay runs no timers.** Nothing in `Host::replay` ticks or wakes: the journalled `fired_<k>` lines are applied as writes and re-derive what the fire did (the setter's writes, the getter's value); every timer a replay arms is cleared by the `fired_<k>` line that follows it, and the ones not yet fired stay armed, as they are in the live host. A replay of the journal equals the live run (tests below).
- **Cycles.** A ring of scheduled definitions, each anchored on what the next one makes (`a` after `time(ref(this.b))`, `b` after `time(ref(this.a))`), is refused: the pack that closes it is parked with `schedule ring: <A> -> <B> -> <A>` as its reason (`pack_errors`, as for a missing import). The check reads the anchors for the properties other scheduled definitions give or write; it is conservative by name.

### Cost

Measured, release build, 20,000 entities with one scheduled getter each (`cliffvm:tests/schedule_1143.rs`, `the_cost_of_a_scheduled_definition`, by hand with `--ignored`; the memory is the process footprint, a rough figure):
- RAM: about 1.3 KB per scheduled definition per entity (the planner's value and its read list, one sorted-set entry and one index entry for the timer). Nothing is stored for the armed second.
- Births: 733 ms against 641 ms for the same 20,000 without the line (the planner is one more getter per entity).
- A tick with 20,000 armed and nothing due: 0.6 us (one look at the earliest second); the same as a seat with none.
- 20,000 due in one wake: 555 ms, 28 us each (a fire is an outside write and a round: journalled, stored, then the getter or the setter runs).

### Flagged, not approved

1. **The calendar form is built through ONE builtin, `cron_next(schedule, after)`** (operator 12-27, terminal). The cron pack keeps its own c1f copy until a cliffvm release carries the builtin and the pin moves; the diff that retires it is under "cron.c1f, later".
2. **The names `armed_<k>` and `fired_<k>`** (the planner and the fire write) are mine: properties of the entity, readable and journalled. Proposal, not approved.
3. **The wake granularity** is the loop's turn (50 ms) and the tick's one second; nothing finer. Proposal, not approved (no constant was added: both exist).
4. **The ring check is by name** (conservative); a false ring parks a pack with its reason.
5. An entity that leaves memory (eviction) keeps its armed timers: the fire loads it for the run, and a reload does not judge it missed (only a seat start does). A scheduled definition loads every stored entity of its class at the start; on a large lazy class that is a cost the operator may want to decline (declare the class RESIDENT, or do not schedule it).
6. A lazy getter cannot carry a line (refused: it has no run of its own). A setter's `fired_<k>` run takes its branches as for a write of its own property; a setter with `on-write`/`on-append`/a key is not special-cased (not tested).

### For docs/time.md and docs/cliffvm.md

- docs/time.md, section "Time", "The schedule line": replace "(spelling approved in shape, the grammar is not built)" with the grammar above (`offset <duration> after <anchor>`, `every <duration>` built; `offset ... before` refused for both kinds with their reasons; the cron string not built); "Lacks": drop "the schedule line on a definition".
- docs/cliffvm.md: a section "The schedule line" with the table, the planner/fire flow, the restart and replay rules and the tests.
- Tests: `cliffvm:tests/schedule_1143.rs` (in process, an injected clock), `cliffvm:tests/syntax_schedule_1143.rs`.

Journal: NO format change. The fire is a `Write` line with writer `schedule` and property `fired_<k>`; an older reader replays it as the plain write it is.

### `cron_next(schedule, after)`: the one cron (built-in function, `cliffvm:src/cron.rs`)

`cron_next(schedule, after)` is the next epoch second STRICTLY after `after` (an epoch second, int or float) that matches `schedule`, in the seat's local zone; null with a reason when the schedule is refused or never matches (`why(...)` reads it). It takes exactly what `membrane/packs/cron.c1f` takes: five fields `minute hour day-of-month month day-of-week` (lists `1,2`, ranges `1-5`, steps `*/5` and `10-40/10`, `*`; numbers only; day-of-week 0-7, 0 and 7 Sunday; when BOTH day fields are restricted a day matches if EITHER does, a field that starts with `*` is not restricted), or `@every <n><unit>` (n a whole number above 0, unit s, m, h, d) which is `after + n * unit` with no minute rounding. The reasons for a refused schedule are the pack's `problem` texts word for word (an empty schedule, an unknown `@` form, `bad @every ...`, `a cron schedule has 5 fields ..., this one has N: ...`, `bad cron field <name>: <token> (...)`, `this schedule matches no day within about 4 years (...)`). Search: the day of the next minute, then the next 62 days, then days 63 to 1462 (a 29 February is found). Reserved name; typed Float; null in is null out.
- **Zone and DST (proposal, not approved; operator 12-27: `cron_next` is THE cron, the pack will call it).** A day matches by its local calendar and a wall time is turned into an instant by the zone's rules AT THAT WALL TIME:
  - an ordinary wall time is read with the offset in force then (unchanged);
  - a wall time that does not exist (the hour the clock skips at spring-forward) fires at the FIRST INSTANT AFTER THE GAP, once: 02:30 on 2026-03-29 in Europe/Berlin is 03:00 local. A `*/30` that meets the gap fires once at 03:00, not at 02:00 and 02:30 as well (the same instant is not given twice: the answer is strictly after);
  - a wall time that happens twice (fall-back) fires ONCE, at its FIRST occurrence: 02:30 on 2026-10-25 is the CEST one; the second 02:30 (CET) does not fire. The wall hour that follows the repeated one (03:00) is the one in force after it.
  - The old rule, the pack's, which the builtin no longer keeps: the offset at the local NOON of the target day (for the day of the next minute, at that minute). On a change day a wall time after the change was right, one before it, or inside the gap, was an hour off (02:30 on 2026-03-29 gave 01:30 local; the repeated 02:30 was read once, at its second occurrence). The cron pack's tests did not pin it: `seat-tests/tests/cron_1143.rs` runs in `Etc/GMT-2` (UTC+2 all year) and lists daylight saving under "not covered". **When `cron.c1f` calls the builtin its behaviour on change days changes to the rule above**; nothing else in it does. The parity table (`cron_next_1143.rs`, taken from that file) avoids change days and is unchanged. `cron_dst_1143.rs` (Europe/Berlin) pins the new rule.
- **The line.** `every <cron string>` is a cron string unless the text after `every` is ONE `<n><unit>` token (then it is the grid `every <n><unit>`). So `every 30s` is a grid, `every */30 * * * *` and `every 0 9 * * 1-5` and `every @every 90s` are cron strings; a cron string that is refused refuses the pack with the builtin's reason. The armed second is `cron_next(text, start of the first arming)`; after a fire it is `cron_next(text, the second that fired)`, and when that is already past (a late wake) `cron_next(text, now)`: late slots are skipped, none are queued. A restart arms the next matching second.
- Tests: `cliffvm:tests/cron_next_1143.rs` (parity table: the schedules and answers of `seat-tests/tests/cron_1143.rs` `a_bad_schedule_is_refused...`, `a_good_schedule_has_no_problem`, `next_is_the_first_matching_minute...` on a clock of UTC+2 from Monday 2026-11-16 10:30:30, plus the cases of the pack's own comments and rules: dom OR dow, the 7 as Sunday, 29 February, `@every`), `cliffvm:tests/schedule_1143.rs` (the line).

### cron.c1f, later (not done here: it can call the builtin only after the pin moves)

The pack's `nx` getter becomes a call and these getters go: `names limits nums toks bad sets dom_star dow_star tod s0 l0 m0 off0 today days_near days_all hundred far` and, from `problem`, everything but the empty-text case and the pending reasons (the builtin's reason is the problem). `text w5 is_every rest every_n every_unit every_s` go too except `every_s` if `late` still needs the interval (it does: keep `is_every`, `every_s` for the `dropped` count). Sketch:

```
-Cron.names ... Cron.far   (the 17 getters above: about 70 lines)
 Cron.problem getter:
-  (the nine-way WHEN chain)
+  why(cron_next(this.text, 0))        -- null when fine: but the `matches no day` reason needs a real base, so:
+  None if this.pbase == None else why(cron_next(this.text, this.pbase))
 Cron.nx getter:
-  (the WHEN chain building {'at', 'base'} from today / days_near / days_all)
+  WHEN this.pbase == None: None
+  ELSE WHEN this.enabled == False or this.problem != None: {'at': None, 'base': this.pbase}
+  ELSE: {'at': cron_next(this.text, this.pbase), 'base': this.pbase}
```
(`@every` stays correct through the same call: `after + n * unit`.) The pack's tests (`cron_1143.rs`) are the proof and must pass unchanged on the released engine.

## Doc changes for the membrane agent: driver receipts are in the journal (#1143, operator 12-27)

cliffvm cannot edit membrane's docs; apply these with the cliffvm commits "doc changes: driver receipts...", "tests, red first: ...", "driver receipts are outside writes...".

An effect's receipt is an OBSERVATION (what the world answered, and when): the engine cannot derive it again and a replay runs no effects, so it belongs in the journal, where the time index and a past view read it.
Before: stamped `trigger:field:driver:<verb>` (a derived write: stored in the row, never journalled), so a replay lacked it (`seat-tests/tests/host_loop.rs` left `_result`/`_rc` out of its comparison).

### What is a receipt (exactly)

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

### What changed

- `cliffvm:src/host.rs` `stamp_driver_writer`: `drain_apply` stamps the receipt of a driver verb `host:driver:<verb>` (an OUTSIDE write, `is_outside`) instead of `trigger:field:driver:<verb>`. `journal_push` then keeps it: `Line::Write {ts, writer: "host:driver:<verb>", eid, prop, new}`, the `ts` of the round that drained it, the row's writer the same stamp.
  The writer name `host:driver:<verb>` is mine (proposal, not approved); it follows `host:door`, `host:boot`, `host:virtual:<setter>`.
- `Host::replay` hands a line with a `host:driver:` writer to the engine as `field:driver:<verb>`, the engine writer it had live.
- Nothing else: the journal format is the same (a `Write` line; the writer is a string), the stored journal (`c_journal`), `journal_next`, the elision, the replay loop.

### Questions asked of the design, and the answers (tests: `cliffvm:tests/receipts_journal_1143.rs`)

- **Does replaying a receipt run a setter again?** It runs the setters that read it, ONCE, as the live run did (the engine gets the same write, with the same writer, in the same order). A replay used to have no receipt, so the setters that react to one did not run at all and what they wrote (a counter, the next effect, a state) was missing from a replayed graph; now they are re-derived like any reaction to an outside write.
- **Does an effect run twice? Does a write double?** No. The effect: the replay host has `effects: false` (no store, no driver thread): a verb write is only consumed (`direct:consumed`), whoever wrote it (a person's journalled line, or a setter's derived write re-derived). What a setter writes in answer to a receipt is derived (`trigger:field:<setter>`), so it is not journalled: the journal holds each receipt once and the setter's effect (a next verb write) is not in it (test: the second statement is asked by a setter on the first receipt; the live journal and the replay's own journal are equal line for line). A replay into a host with effects ON would run the verb writes of the journal again; that was so before this change and is not a supported use (`Options.effects`: "off for a replay").
- **A receipt written by a driver in the replay host?** There is none: effects off means no driver, so nothing writes a receipt except the journal's own lines (and the engine's derived refusal). The journalled value is applied as it was, `finished` (the system clock of the effect) included.
- **Replay equals live including receipts?** Yes for values and writers of every entity and row (test: live seat with two `Store.run` statements, the second asked by a setter, and a refused write; `host_loop`: the door's `listen` and two `respond`s). The rows' `changed` clocks are the store's own bookkeeping read from the host's clock, not from the line: they are not part of the comparison (they never were reproducible: `a_pack_entity_written_outside...` fails on them in this tree, before this change).
- **Virtual classes.** `Request` and `Http` are VIRTUAL in the seat (`door.c1f`): a line about a virtual entity is never journalled (`is_virtual_line`), so their receipts (`respond_result`, `listen_result`...) are NOT in the seat's journal, as nothing about them is. In the seat the journalled receipts are `Store.run` on stored entities (and any verb on a class that is stored). The journal-side change is the same for all; the seat's door is as it was.
- **Old journals.** A journal written before has no receipt lines and replays as before (test: the journal of the live run with the receipt lines removed replays; `run_result` is only the refusal, `ran` is 0). No format break, nothing to migrate, nothing to ask. A new journal read by an OLD cliffvm: the line is a plain write with an unknown writer string, applied as an outside write of the effect's answer; it replays with the receipt (old cliffvm stamps it `host:driver:...` as given).

### Size cost

One `Store.run` that finished adds two lines: `run_result` about 200 bytes for `{id, status, rc, head, finished, changes}` and `run_rc` about 105 bytes (measured on the test's statements, `head` "0 row(s)"). So about 300 bytes a call. The `rows` of a RETURNING statement are in the receipt in full (as many bytes as the rows); `head` is cut at `HEAD_CHARS` (4000 characters) by the driver. Receipts of the door (`listen` about 250 bytes; `respond` about 190 + 110 per request) would cost that only for a stored `Http`/`Request`; in the seat they are virtual and cost nothing.
The stored line (`c_journal`) is always whole. The RAM copy of the journal: `JOURNAL_RAM_MAX_BYTES` (`Host::set_journal_ram_max_bytes`) is UNSET by default (0), so receipts are kept in RAM like every outside write; when the owner sets it, a line longer than that is kept in RAM as `{"elided_bytes": n}` only (the stored line stays whole; a replay reads the store). That threshold is the owner's number and this change adds none.

### docs/cliffvm.md (membrane): lines to change

- l.269 (the Cron pack, "Restart"): replace "**Replay** runs no driver (no store, no timer): the journalled `arm_result` lines re-derive `fired`, `due`, `dropped` and what a setter on `fired` did, and nothing fires again." with: "**Replay** runs no driver and no peer, and fires nothing. There is no `arm_result` (the `Cron.arm` verb left the engine): the timer is the cron peer's, and what the peer says (`cron::Cron:<name>.fired`) is a foreign replica, RAM only, never journalled. So a replay does NOT re-derive `fired`, `dropped`, `late` or what a setter on `fired` did (their cause is not in the journal); the rows keep them across a restart. What a replay does re-derive is what follows from the journalled writes of the seat's own entities (`schedule`, `enabled`)."
- l.350-351 (host loop): "The JOURNAL holds the outside writes only. Derived writes are never in it: replay re-derives them (`Host::replay`)." add: "A driver's RECEIPT (`<verb>_result`, `<verb>_rc` of `drivers::VERBS`, stamp `host:driver:<verb>`) counts as outside: an effect's answer the engine cannot derive again, kept with its time; the refusal (`driver:refused`) is derived and is not."
- l.353-355 (the test): "A driver's receipt (`*_result`, `*_rc`) is an effect's answer and is not re-derived: a replay runs no effects, so the comparison leaves those props out." becomes "A driver's receipt is journalled: the comparison includes it (`*_result`, `*_rc`), and `cliffvm:tests/receipts_journal_1143.rs` shows the journal lines, the replay, a setter that reacts to a receipt (once), and a journal without receipts."
- l.239 and the line that says the journal "holds ALL outside writes": add the receipts to the list of what an outside write is.
- docs/graph-link.md l.99: "A read-once and a query answer are receipts of the effect (like `Fetch`/`SqlQuery`, journalled, `docs/cliffvm.md:280`): a replay applies them and never asks." is not true of today's engine (Fetch and SqlQuery left; a peer's answer is a replica). Say: "A `val` is an outside write by the link driver, RAM only: a replica is never stored or journalled. The journalled receipts are those of the seat's own driver verbs (`host:driver:<verb>`)."
- docs/semtext-and-legs.md l.148: "the Fetch driver's receipt is a derived write (`driver:request`)": Fetch is gone; a driver receipt is now journalled (outside), and a MAPPED class is still journalled whole for the reason that holds there (a vector made by a rule from a peer's answer).

### membrane's seat-tests/tests/host_loop.rs (membrane edits it when the pin moves)

`state()` stops skipping receipts: delete the `skip`/`clean` lines and compare `h.snapshot()` and `h.rows()` as they are, minus the `changed` map of each row (see above). `a_live_run_is_journalled_outside_only_and_replays_to_the_same_state` asserts the door's `listen_result` (`host:driver:listen`) and the two `respond_result` lines are in the journal; the same asserts hold in membrane's copy only if its `Http`/`Request` are not virtual there (the test does not load `door.c1f`, so they are not). A copy of the file, without the boot-pack test that needs membrane's `packs/boot.c1f`, runs in cliffvm as `cliffvm:tests/host_loop.rs`.

### Not done / open

- The refusal is not journalled (above): the operator's call.
- The writer name `host:driver:<verb>` is a proposal.
- No test runs the effects-ON replay (not a supported use).
- The time index and a past view read the lines; they are not built here.

## 0.8.6: a write lands on a declared property (cliffvm `dd2820c`..`9cfb82e`)

Every write (a setter's, an outside write, a constructor argument, the props of an outside birth) must name a property that a class of the entity declares: a `PROP`, a getter or a setter. The engine declares its own (its properties, `ENGINE_VOCAB`, its native verbs, the classes it makes, the boot facts). Applied in docs/cliffvm.md, "A write lands on a declared property" (membrane `5994bb1d`, `1dec3b7f`). Packs that write a property no class declares must declare it with a `PROP` line before they run on 0.8.6.


## 0.8.7: the property type `any`

`PROP <Class>.<name>: any` declares a property that holds a value of any kind (what an expression gave: a number, text, a list, an object). docs/cliffvm.md, the list of PROP types in "A write lands on a declared property": add `any`.

## 0.8.8: the peers of the fact are entities

At the first turn each peer of the fact `peers` becomes the entity `Peer:<name>` with its `entry` (the launch fact wins over a stored entity), and is managed like any other: a changed `entry` replaces it, a retired entity stops it, a seat started on an erased store makes them again. The comment of `Peers::entities` and docs/graph-link.md section 18 (membrane) say so.

## 0.8.9: a destroyed entity leaves nothing in the core

No doc of membrane changes. `Core::hear` of a destroy (a null write on the entity) now forgets what the engine remembers of its last evaluations (`why`, `nulled`, `locals`, `getter_reads`), as `unload` did; before, every retired entity (each web request) left ~500 rows there and the seat grew ~250 KB per request (test `tests/remove_forgets_1143.rs`). Also: the `alloc-stats` breakdown (`Core::mem_sizes`) no longer deadlocks (`ref_ix` was borrowed twice in one statement; `cache.len()` needed `borrow()`).

## 0.8.10: the Python <-> c1f transpiler (cliffvm `src/pyc1f/`, docs/python-c1f.md)

Three builtins: `py_error(python, message, header)` gives an engine refusal of the c1f the seat made the line of the Python (`header` = lines the seat wrote before it); `py_to_c1f(text)` makes the c1f of the model's Python (an Error whose reason is the refusals, one per line, `line L, col C: \`written\`: why`); `c1f_to_py(text)` shows a pack as Python. The Rust API is `cliffvm::pyc1f` (`python_to_c1f(src, &Options{pack, version, imports, functions})`, `c1f_to_python`, `engine_error`). Not wired into any membrane prompt. cliffvm:docs/python-c1f.md is the reference; add it to docs/README.md when membrane uses it.

## 0.8.11: what a writer wrote to one peer in a turn goes as ONE `wr` with `writes` (cliffvm `src/peers.rs`, `tests/peers_v2_1143.rs`)

docs/cliffvm.md, where the writes to entities of other namespaces are described (a setter's write to `ns::Class:x.prop` goes to the peer that owns `ns`): replace "each write is one `wr` frame" with: **the writes ONE writer made in one turn of the seat to entities of ONE peer go to it as one `wr` frame in the batch form of graphlink (`wid`, `writes: [{id, prop, value}, ...]`, in the order they were made), which the peer applies whole or not at all and answers with one `res`.** So a door that makes an entity in a peer's namespace by writing its props in one setter run (`FOR k IN keys(props): (spec).[k] = props[k]`) shows the peer the whole entity in one frame. Rules:

- Only the writes of the same writer (the entity whose setter ran) to the same peer are one batch; two peers get one batch each; two writers get one batch each.
- One write is a plain `wr` (`wid`, `id`, `prop`, `value`), exactly as before. A birth from values (`ns::Note:x = make('Note', {...})`, prop `""`, value `{cls, props}`) is a write like any other and may be one of a batch.
- The answer: `res` `ok` clears the writer's `outbox` by what the frame carried; `res` `refused` is the refusal of the writer ONCE, with the peer's reason (as for a single write). All or nothing is the peer's: a refused batch made none of its writes.
- Version: the seat offers graphlink version 2 only and refuses a peer that does not speak it, and the batch form is part of the `wr` op of that version (graphlink-core 0.2.0 and later), so there is no link on which the seat falls back to one `wr` per write.
- A peer program (graphlink-core) receives it as `Op::WrBatch { wid, writes }` from `Link::receive`, applies the writes as one run and sends `Op::Res { wid, refused }`; a peer that only matches `Op::Wr` does not see a batch and must add the arm. The frame: `{"op":"wr","wid":"7","writes":[{"id":"os::Process:x","prop":"argv","value":["/usr/bin/uname"]},{"id":"os::Process:x","prop":"cwd","value":"/tmp"}]}`.
- graphlink docs/frames.md, the `wr` row: "the seat does not send it yet" becomes "the seat sends it for the writes of one writer in one turn to one peer".

## 0.8.12: a value a peer pushes onto its own entity is a row of `changes(since)` (cliffvm `src/fields.rs` `Fields::apply_val`, `tests/peer_changes_1143.rs`)

docs/cliffvm.md, where the change feed `changes(since)` is described (rows `{seq, eid, prop, new, by}` of the writes the seat decided on): add that **a value the owner of a namespace pushes onto an entity of its own (`hass::Sensor:kitchen.state`, a file of the fs peer) is a row too, with `by` the peer's namespace (`hass`)**, so the mind sees what a peer changes as it sees what a setter changes. Rules:

- A row is made for each property whose pushed value DIFFERS from the one the entity holds; a push of the same value is no row. The first values of an entity that arrives are rows (each property went from nothing to a value); the arrival, retirement or refusal of the entity itself has no row.
- The seat's own write to a peer's entity is not recorded by this path (it is the row its setter made, `by` the writer); the entities of the link's own bookkeeping (`<ns>::#meta:...`) and `VIRTUAL` classes are no rows, as before.
- The feed keeps its 4096 rows; with a peer that mirrors many fast sensors the window of `changes(since)` is short, so a reader that is slower than the peer misses the rows that left it (membrane's mind reads it once a minute and keeps one case for each entity.property, docs/mind.md, "Changes").

## 0.8.13: `Pack:<name>.py`, a pack as Python (cliffvm `src/host.rs` `pack_py`, `src/fields.rs` `pack_src`, docs/python-c1f.md "A pack as Python", `tests/pack_py_1143.rs`)

docs/cliffvm.md, "Pack entities": after the paragraph on writing `text`, add: **A Pack entity also has `py`, the pack as Python.** Reading `py` gives `c1f_to_py` of the c1f the pack runs; writing `py` transpiles the Python (`py_to_c1f` with no `known`: the text is a whole pack, not a `Phase` class) and writes the c1f to `text` as the same writer would, so loading, hot reload, the `loaded`/`error`/`good_text` mirror, the `PACK` line rule and "a refused text keeps the old pack running" are those of `text`. A Python the transpiler refuses sets `error` (`line L, col C` in the model's Python) and changes nothing else; an engine refusal of the c1f has its `line N` told as the line of the Python. The line "Packs from the FOLDER stay files" stays true: a folder pack is an entity only when a grant made one (`Pack:door_tools`), and then `py` shows it; A pack of the folder is READABLE as `Pack:<name>` (`text`, `py`, `loaded`; `meta`, `instances('Pack')`) from a view in the engine's `defs` map, never stored; a write to it makes the entity that replaces the file's pack. `py` in the born props of a Pack (the `create` tool) is a write of `py`; both `text` and `py` in one birth are refused. Replace the doc line "Packs from the FOLDER stay files: loaded once at start, not entities, not reloaded" with: "loaded once at start and not reloaded; read as `Pack:<name>`, replaced by writing that entity".
- The door's write reply (`pack_reactions`, `rx_pack`) also tells `loaded` for a write of `py`. `entity_query`/`entity_read` without a prop read the store and do not list the folder packs; `meta`/`attr`/`instances` do (`mind` pack wording is membrane's).
