# Doc changes for the membrane agent (docs/cliffvm.md, docs/time.md), #1143: when a property last changed

cliffvm cannot edit those; apply them with the cliffvm commits named here.

## `<entity>.updated_<prop>` (PROPOSAL, NOT APPROVED: the spelling)

docs/cliffvm.md, right after the `updated` paragraph (l.200), add:

- **`<entity>.updated_<prop>`** (VM-provided, READ-ONLY, read from a block or a getter like `updated`): the epoch time of the last CHANGE OF VALUE of `<prop>`, for a stored property and for a getter's value.
  A write of the same value is no change (it moves neither this nor `updated`); a clear (a write of null) is a change; the first value (a birth's, a getter's first) is a change at that round's time. While the property never had a value it is a null with the reason
  `Absent:<eid>.<prop> has never had a value`. A getter that reads it depends on it: it computes again when `<prop>` changes (nothing else wakes it; a write of the same value computes it again and it reads the same time).
  Times are the ROUND's: an outside write's own time, and every derived write of that round takes it, so a replay (which applies the journal's times) ends with the same times (the same rule as `updated`).
  A STORED property's time is kept in its row (`body.changed`, `{prop: time}`, written with the row in the same transaction) and survives a restart and an eviction. A GETTER's value is never stored, so its time is RAM: it starts again when the entity loads (a restart, or an eviction and reload) with the time of the round that computes it first;
  within one run, and in a replay of the journal, it is the time of its last flip. A row an older seat wrote has no `changed`: its properties read as never changed until they change.
  An entity that holds a property named exactly `updated_<prop>` (a getter's value included) reads its own: the VM's value does not shadow it (the rule of `touched`). A write of such a name is an ordinary write.
  Tests: `cliffvm:tests/prop_time_1143.rs`.
- docs/cliffvm.md l.200 `updated` paragraph: add "(per property: `updated_<prop>`)".
- docs/time.md, "Schedule on a definition": the anchor "a property's last write" is `<entity>.updated_<prop>` (the time of its last change of value); a getter's flip is the same name on the getter (`updated_<getter>`). The offset itself is not built: only the anchor value is.
- The hand-made stamps packs write (`reply_at`, `seen_at`, `last_input_at`, `done_at`) can be replaced by reading `updated_<prop>` of the property they stamp; no pack is changed here.

Journal: NO format change. Old journals read as before; the new `changed` key of a stored row is optional and ignored by older readers of the row.
Cost: one `(prop -> f64)` entry per property in RAM (`Core::changed`), 93 bytes measured per property (50,000 entities x 5 properties: 22.9 MB on top of 74.8 MB for the entities); one hash insert per value change in `Core::hear`
(500,000 writes through `hear` took 287 ms in all, release build; the extra insert was not timed alone: no baseline run). The mark of the time name per write is one flag test until some getter reads an `updated_<prop>`.
A stored row grows by `"changed": {prop: time}` (about 20 bytes per property).
