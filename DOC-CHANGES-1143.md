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
