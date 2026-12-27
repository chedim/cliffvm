# Doc changes for the membrane agent (docs/cliffvm.md, docs/time.md), #1143: `time()` and `time(ref)`

cliffvm cannot edit those; apply them with the cliffvm commits named here. The spelling is APPROVED (operator 12-27): `time()` and `time(<property>)`. (The `<entity>.updated_<prop>` form of the first draft is gone.)

## `time()` and `time(ref)` (built-ins, docs/cliffvm.md built-in list)

- **`time()`**: the current time in the view being read, epoch seconds: the evaluation's clock (the host's injected clock today; a seek will move it). A getter that reads it is computed again at every tick, exactly as one that reads `clock`.
  `clock` stays as it is (a name bound in each evaluation, not a call; many packs and the engine's own timers read it): `time()` and `clock` give the same value. Swapping `clock` for `time()` is not a clean swap yet: the engine binds `clock` by name in seven evaluation paths and tracks readers by the name; `time()` rides on that binding.
- **`time(ref)`**: the epoch time the property named by `ref` last CHANGED, for a stored property and for a getter's value. `ref` is passed as the PROPERTY ITSELF (entity + property), not its value: the call site is `time(this.beats)` / `time(x.big)`; the value is not read and the getter does not depend on it.
  A getter that calls `time(ref)` depends on that property's change time: it computes again when the value changes, and not for a write of the same value.
  An argument that is not a property path (`time(a + b)`, `time(3)`, `time(this)`) is refused: an error with the reason `time: needs a property, not a value`.
  A write of the same value is no change (it moves neither this time nor `updated`); a clear (a write of null) is a change; the first value (a birth's, a getter's first) is a change at that round's time. While the property never had a value it is a null with the reason `Absent:<eid>.<prop> has never had a value`.
  Times are the ROUND's: an outside write's own time, and every derived write of that round takes it, so a replay (which applies the journal's times) ends with the same times (the same rule as `updated`).
  A STORED property's time is kept in its row (`body.changed`, `{prop: time}`, written with the row in the same transaction) and survives a restart and an eviction. A GETTER's value is never stored, so its time is RAM: it starts again when the entity loads (a restart, or an eviction and reload) with the time of the round that computes it first;
  within one run, and in a replay of the journal, it is the time of its last flip. A row an older seat wrote has no `changed`: its properties read as never changed until they change.
  Tests: `cliffvm:tests/prop_time_1143.rs`.
- docs/cliffvm.md l.200 `updated` paragraph: add "(per property: `time(<entity>.<prop>)`)". `updated` and `touched` are unchanged.
- docs/time.md, "Schedule on a definition": the anchor "a property's last write" is `time(<entity>.<prop>)` (the time of its last change of value); a getter's flip is the same call on the getter (`time(this.big)`). The offset itself is not built: only the anchor value is. Not built either: `ref of <type>`, `after`, `before`, `at`.
- The hand-made stamps packs write (`reply_at`, `seen_at`, `last_input_at`, `done_at`) can be replaced by `time(<entity>.<prop>)` of the property they stamp; no pack is changed here.

Journal: NO format change. Old journals read as before; the new `changed` key of a stored row is optional and ignored by older readers of the row.
Cost: one `(prop -> f64)` entry per property in RAM (`Core::changed`), 93 bytes measured per property (50,000 entities x 5 properties: 22.9 MB on top of 74.8 MB for the entities); one hash insert per value change in `Core::hear`
(500,000 writes through `hear` took 287 ms in all, release build; the extra insert was not timed alone: no baseline run). The mark of the time name per write is one flag test until some getter reads an a property change time.
A stored row grows by `"changed": {prop: time}` (about 20 bytes per property).
