# Doc changes for the membrane agent (docs/cliffvm.md, docs/time.md), #1143: `time(...)`, `ref(...)`, `ref of <type>`

cliffvm cannot edit those; apply them with the cliffvm commits named here. The spellings `time`, `ref(<property>)` and `ref of <type>` are APPROVED (operator 12-27). The conversion grammar of `time(<text>)` is the operator's to extend.

## `ref(<property path>)` and `ref of <type>`: one concept, two sides (built-in list, declaration types)

A REFERENCE is a value that names a property, entity + property, without reading it.
- **Calling side, `ref(<path>)`**: a special form. The path (`this.beats`, `x.big`, `Chat:1.state`) is never evaluated as a value: only the entity before the last dot is. It yields a reference value. `ref(a + b)`, `ref(3)`, `ref(this)` are refused: an error with the reason `ref needs a property path`.
  Making a reference does not read the property: a getter that only builds `ref(this.p)` does not depend on `p`.
- **Consuming side, `ref of <type>`**: the declared type of an argument or property that takes a reference to a property holding that `<type>`; spelled like `list of <type>` (`text`, `number`, `bool`, `object`, `list of ..`, a class). It parses and prints in verb signatures and `PROP` declarations.
  OPEN, a format decision for the operator: a reference is NOT STORED yet (a property cannot hold one: a write of a reference to a stored property is refused, `to_json` of a reference is an error, the journal never sees one). A stored reference needs a form in the row and the journal (`{"$ref": ..}` is the entity's already); stopped at the doc and the test.
- Reading a reference's value is not built.

## `time(...)`: dispatches on the TYPE of its argument (built-in list)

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
