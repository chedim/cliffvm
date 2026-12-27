# Doc changes for the membrane agent (docs/cliffvm.md, docs/time.md), #1143: the schedule line of a getter or a setter

cliffvm cannot edit those; apply them with the cliffvm commits named here. The design is the operator's (12-27); what is NOT approved is listed under "Flagged". Not built, as asked: reading the past, `seek`, `after`/`before`/`at`, the langolier, the model's wake, `ELSE` enforcement.

## What it is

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

## How the text is read, and where the line lives

Grounded in `cliffvm:src/syntax.rs` (`parse_pack_in`): a pack is read line by line. A getter is `<Class>.<prop> getter:` plus its expression on the header line or on the indented lines under it (locals, the value, `WHEN` arms); a setter is `<Class>.<prop> on-setter <name>:` plus indented `WHEN`/`ELSE`/`ALWAYS` branches of `target.prop = expr` lines. The result is `Getter {cls, prop, expr, ...}` and `OnSet {name, cls, prop, when, writes, els, ...}` in `cliffvm:src/fields.rs`; `compose` stacks the layers (a getter's arms of every layer form one expression; a setter of the same class, property and name in a higher layer replaces the one below).

The existing grammar CAN take a trailing line, with no change to what it reads today: an indented line that begins with `offset <digit>` or `every <digit>` / `every @` is not an expression (two names side by side), not a local (`name = expr`) and not a write, so it is unambiguous in a getter body and in a setter body. It is recognised before those readings and stored on the definition (`Getter.sched`, `OnSet.sched`, a `Sched` value); `print` writes it back (`parse(print(s)) == s`). In a multi-arm getter the line goes after the last arm and belongs to the whole definition (the field); of several layers the TOP layer's line is the one in force (the layer that supplies the arms' first match supplies the clock, a layer without a line does not remove the one below).
So the chosen form is: the last indented line of the body, `offset <duration> after <anchor>`, `offset <duration> before <anchor>` or `every <duration>`. No new header, no new block.

## How it arms, how it runs

- **A planner per definition, a getter.** `compose` adds, for each scheduled definition on class `C` named `k` (the getter's property, or the setter's name with `-` as `_`), one hidden getter `C.armed_<k>`: for `offset ... after` its expression is `(<anchor>) + <seconds>`, so its value is the epoch second the definition is armed for; for `every` it is the schedule text (a constant that changes when the line is rewritten). It is an ordinary getter: the engine's own read tracking makes it recompute when, and only when, something the anchor read changes. That is how an anchor that MOVES re-arms the definition (as the Future pack's `at` does), how a rewrite re-arms it (the planner's text changes, so it is computed again for every instance) and how a removal disarms it (the planner is gone; its timers are dropped). An anchor that has no time is a null with a reason, so the planner is a null with that reason (`why(this.armed_<k>)`) and the definition is UNARMED.
- **The armed time is RAM.** One entry per (entity, definition) in `Fields::timers` (a sorted set of `(epoch second, entity, planner)`) and one in its index; nothing is stored. It is re-derived at every load: the planner is computed again when the pack loads and the entity is born or read from the store, so a seat start arms every scheduled definition from its text.
- **No polling.** The planner reads no clock (the engine's `clock` input, `CLOCK`, is not marked for it: it is not a clock reader and it does not recompute per tick). The one wake is `Fields::take_due(now)`: the smallest entry of the sorted set, an O(1) look when nothing is due. `Host::wake_due` is called by `Host::tick` and by every turn of `Host::run` (every 50 ms): the loop wakes at the chosen time, not on a getter's recompute. `Host::next_wake()` names the next armed second.
- **A fire is an outside write, so it is journalled.** When the time comes the host writes `fired_<k> = <the armed second>` to the entity (writer `schedule`) like any outside write: stored, journalled, replayable. The write itself is what the engine reacts to: for a getter it marks the getter dirty and the round re-evaluates it; for a setter it runs that setter once (its branches chosen as for a write of its property; `this.<prop>` is what the entity holds). A one-shot is never armed again for a second that is at or below its `fired_<k>`: that is how a restart knows it already ran. A recurring definition is armed again for the next second of its grid after the fire (a late wake skips the slots it missed; no catch-up).
- **Restart.** At a seat start (`Host::rebuild`) a one-shot whose armed second has passed and that never fired FAILS with the reason `its time passed while the seat was down`: a getter's property reads as an Error with that reason (`failed`), a setter leaves its receipt (`refused`) on the entity; nothing is run. A recurring one is armed for its next second. A stored entity of a class that has a scheduled definition is loaded at the start (`Host::rebuild`) so that every one is armed from its text; a class that is not RESIDENT and has none of that is as lazy as before. A one-shot whose anchor moves later re-arms and, because it is later than its `fired_<k>`, may run again.
- **Replay runs no timers.** Nothing in `Host::replay` ticks or wakes: the journalled `fired_<k>` lines are applied as writes and re-derive what the fire did (the setter's writes, the getter's value); every timer a replay arms is cleared by the `fired_<k>` line that follows it, and the ones not yet fired stay armed, as they are in the live host. A replay of the journal equals the live run (tests below).
- **Cycles.** A ring of scheduled definitions, each anchored on what the next one makes (`a` after `time(ref(this.b))`, `b` after `time(ref(this.a))`), is refused: the pack that closes it is parked with `schedule ring: <A> -> <B> -> <A>` as its reason (`pack_errors`, as for a missing import). The check reads the anchors for the properties other scheduled definitions give or write; it is conservative by name.

## Cost

Measured, release build, 20,000 entities with one scheduled getter each (`cliffvm:tests/schedule_1143.rs`, `the_cost_of_a_scheduled_definition`, by hand with `--ignored`; the memory is the process footprint, a rough figure):
- RAM: about 1.3 KB per scheduled definition per entity (the planner's value and its read list, one sorted-set entry and one index entry for the timer). Nothing is stored for the armed second.
- Births: 733 ms against 641 ms for the same 20,000 without the line (the planner is one more getter per entity).
- A tick with 20,000 armed and nothing due: 0.6 us (one look at the earliest second); the same as a seat with none.
- 20,000 due in one wake: 555 ms, 28 us each (a fire is an outside write and a round: journalled, stored, then the getter or the setter runs).

## Flagged, not approved

1. **The calendar form is built through ONE builtin, `cron_next(schedule, after)`** (operator 12-27, terminal). The cron pack keeps its own c1f copy until a cliffvm release carries the builtin and the pin moves; the diff that retires it is under "cron.c1f, later".
2. **The names `armed_<k>` and `fired_<k>`** (the planner and the fire write) are mine: properties of the entity, readable and journalled. Proposal, not approved.
3. **The wake granularity** is the loop's turn (50 ms) and the tick's one second; nothing finer. Proposal, not approved (no constant was added: both exist).
4. **The ring check is by name** (conservative); a false ring parks a pack with its reason.
5. An entity that leaves memory (eviction) keeps its armed timers: the fire loads it for the run, and a reload does not judge it missed (only a seat start does). A scheduled definition loads every stored entity of its class at the start; on a large lazy class that is a cost the operator may want to decline (declare the class RESIDENT, or do not schedule it).
6. A lazy getter cannot carry a line (refused: it has no run of its own). A setter's `fired_<k>` run takes its branches as for a write of its own property; a setter with `on-write`/`on-append`/a key is not special-cased (not tested).

## For docs/time.md and docs/cliffvm.md

- docs/time.md, section "Time", "The schedule line": replace "(spelling approved in shape, the grammar is not built)" with the grammar above (`offset <duration> after <anchor>`, `every <duration>` built; `offset ... before` refused for both kinds with their reasons; the cron string not built); "Lacks": drop "the schedule line on a definition".
- docs/cliffvm.md: a section "The schedule line" with the table, the planner/fire flow, the restart and replay rules and the tests.
- Tests: `cliffvm:tests/schedule_1143.rs` (in process, an injected clock), `cliffvm:tests/syntax_schedule_1143.rs`.

Journal: NO format change. The fire is a `Write` line with writer `schedule` and property `fired_<k>`; an older reader replays it as the plain write it is.

## `cron_next(schedule, after)`: the one cron (built-in function, `cliffvm:src/cron.rs`)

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
