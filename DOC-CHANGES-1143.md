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
