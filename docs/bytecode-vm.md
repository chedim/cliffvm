# A bytecode VM for cliffvm (design, not built)

Status: a design with one measured prototype, written 2026-12-28 (w122). **Nothing in `src/` changed.** Every number or rule marked *(proposal, not approved)* is the designer's and needs the operator's yes. Numbers marked *measured* come from a scratch prototype (a stack machine over the subset of the expression language the shipped packs use most, built in a copy of this repo at 0.8.9, not committed) run on the shipped packs of babyseat (99 `.c1f` files: 2,450 getters, 561 setters, 3,475 setter statements, 6,129 expression texts). *Not measured* and *not checked* say what they say.

## 1. What the engine is today

- **Evaluation is a tree walk.** `expr::parse_block` makes a `Node` tree (21 kinds, `src/expr.rs:202`); `ev`/`ev_node` walk it (`:1786`). A name is looked up by string through a chain of scopes (`Env::get`); a builtin is dispatched by `call(f: &str, ...)`, a string `match` of about 58 names plus the host's functions (`instances`, `sql`, `near`, ...).
- **Dependency recording is not in the evaluator.** The evaluator only calls `World::attr(eid, prop)` (and `host`, `refs`, `changed_at`, `is_class`, `meta`...). The recorder is the `World` implementation `Traced` (`src/vm.rs:629`): it pushes `(eid, prop)` into a list per evaluation. Special reads use magic keys: `\0class` (`instances`), `\0refs` (`referencing`), `\0vectors` (`near`), `\0sql`, `\0changed:<prop>` (the time a property last changed).
- **A getter's text is its stored form.** `Getter { expr: String, parts, layers, sched, ... }` (`src/fields.rs:164`); the tree is parsed on demand by `Cache::get(text)` (`expr.rs:958`), a map keyed by the whole text that is **cleared when it passes 4,096 entries**. The shipped packs hold 6,129 texts.
- **A setter is not one expression.** `OnSet { when, writes: Vec<(target, prop, expr text)>, els, ... }`: a list of write triples with markers (`LET`, `FOR`/`END`, `APPLY`, `SUPER`, the birth `CTOR`, the death `KILL`), interpreted by `Fields::run_writes` (`fields.rs:2898`). Every statement's expression is evaluated by its own call (`Core::eval_item`/`eval_items`), with the locals passed as JSON (`Item::Val(J)`), so a value takes a JSON round trip between statements. Writes go to a work queue; an `Undo` log undoes the whole setter run when one write is refused.
- **Schedules are metadata.** `offset`/`every`/cron are `Sched` on the definition (`syntax.rs:180`); the engine adds a planner getter (`armed_<name>`) and arms a timer (`Fields.timers`). No instruction knows about them.
- **The step budget** is `Budget` (`expr.rs:102`): 1 step per node evaluated (`ev` charges 1) plus 1 more per binary operator; the limit `DEFAULT_EVAL_BUDGET = 100_000` is commented in the code as *a threshold the operator still has to approve*. Over it the value is the reasoned null `budget exceeded (N steps)`. A native builtin is one step however large its input.
- **Static analysis walks the tree too:** `infer.rs` (760 lines, 44 uses of `Node::`) infers types and the static read graph (`getter_reads`) that orders getters into levels; `Node::classes()` lists the classes an expression names. These need a tree (or something with its structure) whatever executes.
- **Code is never journalled.** The journal holds writes (`Line::Born`/`Line::Write` with `ts`); packs are text in the store. Replay re-runs the same text. So a compiled form is a *cache* derived from text, not state.

## 2. What was measured (prototype, this Mac, release build)

The prototype compiles 5,823 of 6,129 texts (95%); the 306 left contain `x is Class` (204), entity literals (23), comparison chains of more than one operator, and `fold`/`time`/`ref` calls. It reuses the engine's own helpers (`arith`, `index_value`, `call`, ...), so only dispatch differs.

| what | tree | bytecode | note |
|---|---|---|---|
| differential on a pure world, 5,823 texts | | | **0 differences** in result or in error text (1,472 of them are errors) |
| entity reads, in order, as the recorder sees them | | | **0 texts differ** over 8,581 reads |
| `Mind.queue`, 100 cases | 53.0 µs | 50.7 µs | ratio 0.96 |
| `Mind.queue`, 1,000 cases | 508 µs | 488 µs | 0.96; with a read-recording world like `Traced` 0.94 to 0.95 |
| 3,605 setter conditions and write values, one evaluation each | 209 ns | 232 ns | 1.11: slower (the stack and locals are allocated per run) |
| the same, through the engine's per-evaluation path (cache lookup by text + env map built + tree) | 350 ns | | 141 ns of fixed cost per evaluation outside the nodes |
| `[x*2+1 for x in xs if x>3 and x<900]`, 1,000 items | 122 µs | 93 µs | 0.77 |
| `[{'k': x, 'v': x+1} for x in xs if x>3]`, 1,000 items | 176 µs | 140 µs | 0.79 |
| `[(x if x>500 else 0-x) for x in xs]`, 1,000 items | 64 µs | 49 µs | 0.77 |
| memory, 6,129 texts | 9,167 KB live heap (1,532 B/text, 90.7 B/node, `size_of::<Node>()` = 56) | 5,306 KB for the 5,823 it compiles (about 930 B/text) with 12-byte instructions | about 40% less |
| compact encoding (1 opcode byte + LEB128 operands, pools by their text) | | 115 B/text, 2.14 B/instruction (code only) | for storing, not for running |
| step count, same texts | 58,434 | 60,195 instructions | **ratio 1.03** over the corpus |
| step count, `Mind.queue` 1,000 cases | 11,935 | 16,604 | **1.39**; comprehension micro-benchmarks 1.23 to 1.46 |

Where `Mind.queue` (1,000 cases) spends its time, on the tree: `instances('Case')` 31 µs, the inner comprehension (reads, comparisons, a dict per row) 348 µs, `sort_by` over 600 dicts 182 µs (a native builtin), all of it 525 µs. The 2,000 entity reads alone cost 84 µs on a mock world (42 ns each; the real `Traced::attr` does more). **So dispatch is about 5% of a real getter; the rest is value cloning, builtins and reads. Bytecode does not change that.** It helps only loops of cheap arithmetic (20 to 25%), and on tiny evaluations it hurts unless the run setup is made free.

The memory problem of Memo is not code. The diagnostic line of the 08:11 run on 2026-12-28 (units: rows/KB): `core.docs` 1,187/24,839, `fields.deps` 20,763/28,739, `fields.reads` 12,099/31,013, `core.expr_cache` 1,401 entries (its bytes are not counted by the breakdown). The dependency rows are most of it and a bytecode would keep every one of them.

*Not measured:* an end-to-end seat run; frame slots for roots (the prototype looks roots up by name); builtin ids instead of the string `match`; a register layout; the wasm build.

## 3. The command set

### 3.1 The principle (operator, 2026-12-28)

*An operator is a getter-setter combo over raw memory, and so is a function call.* So: a computation is a **pure getter over its inputs** (`CALL`); memory is touched by exactly two instructions, `READ` (a getter of a cell, the read recorded as a dependency) and `WRITE` (a setter of a cell, into the round's buffer); and control flow exists only where skipping matters. Constructing an entity is calling its class: `CALL` builds the birth record, `WRITE` with the birth mode applies it, as `entity = Class(...)` is today a write of the pseudo-property `CTOR` (`syntax.rs`, `(new)`); `entity = None` is `WRITE` with the death mode (`KILL`).

### 3.2 The machine

A **stack machine** with frame slots (proposal, not approved). Why: the tree already evaluates operands left to right and the dependency order is that order; a stack machine keeps it by construction (measured: 0 differences in 8,581 reads), compiles in one pass from the tree, and is the smaller encoding (2.14 B/instruction). A register layout (the Lua 5.4 form, `A B C` operands in frame slots) saves dispatches: `ADD A B C` is `LOAD LOAD CALL STORE` here; the count would fall, by an amount *not measured*. It needs the same instruction kinds, so the choice can be made later without changing the design below.

The **frame**: slot 0 `this`; the next slots the *roots* the chunk declares in its header (`clock`/the cursor's now, the key-bind name, the setter's locals), bound by the host at entry; then locals and loop variables, numbered at compile time (a `Let`/loop variable is the slot at its depth). The name lookup by string is gone. A pronoun (`it`, `them`) is not a slot: it stays a host read, as `pronoun()` is.

### 3.3 Instructions (15 kinds; names and encoding are a proposal, not approved)

| instruction | operands | effect |
|---|---|---|
| `CONST` | pool index | push a constant |
| `LOAD` / `STORE` | slot | push a slot / pop into a slot (`this`, roots, locals, loop variables) |
| `CALL` | callee id, argc [, keyset] | pop argc values, push the result of a **pure** function: an operator, a builtin, a host function, a class (the birth record). Named arguments through the keyset |
| `READ` | property name, or `*` for the key on the stack; time flag | pop the entity (or dict, list), push the value; **an entity read goes through `World::attr` and is recorded**; a dict or list read is pure. One instruction, polymorphic on its operand, exactly as `Index`/`Attr` are today |
| `WRITE` | property name, or `NEW`, or `KILL`; time flag | pop the target and the value; hand them to the round's host (below). The host answers continue or refused |
| `J` | target | jump |
| `JAND` / `JOR` | target | keep-value jump: if the top is an Error or falsy (truthy) jump keeping it, else pop. The `and`/`or` rule *an Error operand is the answer* |
| `JIF` | else, end | the ternary: pop the condition; an Error is the result; falsy goes to else |
| `JARM` | next | a `WHEN` arm: pop the condition; falsy goes to the next arm; an error in the condition ends the setter with the receipt the engine writes today (`choose_branch`) |
| `ITER_BEGIN` | end | pop the list (a null is empty, an Error is the result and jumps to end, anything else is the reasoned error) and push an iterator |
| `ITER_NEXT` | slot, done | bind the next item to the slot or jump to done |
| `ITER_PUSH` / `ITER_END` | | collect an element (comprehension; a `FOR` in a setter does not) / pop the iterator and push the list |
| `RET` | | end; the value is the top of the stack |

`Is`, `Ent` (an entity literal's id), `Dyn` (`${...}`), list and dict construction, every operator and every comparison of **one** operator are `CALL`s with a callee id. A comparison chain of more than one operator (`a < b < c`) needs jumps (the later operands are not evaluated after a false one) and is compiled as `JAND`s over a temporary slot.

### 3.4 What this merges, and what does not fit

The prototype has 24 instruction kinds. In the design, `MkList`, `MkDict`, `Bin`, `Cmp`, `Neg`, `Not`, `Dyn`, `CallB` (eight) become `CALL`; `AttrOf`, `Get` become `READ`; `Root`, `Local` become `LOAD`; `IterCond` becomes `JARM`/`JAND`; `Pop` goes.

What does **not** fit "everything is one call":

1. **Error and null rules differ per callee.** Today every call "over an Error is that Error" except `why`; `==` and `!=` read an Error as a non-null (`x == None` is the null test); `is Error` tests a kind; a null operand gives the null with its reason (`null_of`), and an error caused by a null argument is a null. These are *flags in the callee table* (`pure`, `error_passes`, `null_test`, `raw`), not instructions; the table has about 23 operators, 58 builtins and the host's functions. Keep them in one table so the rule is one place.
2. **`ref(path)` and `time(ref(path))` do not evaluate their argument as a value.** `ref` makes the address without reading; `time` reads the property's *change time* (a different cell: `\0changed:`). They are `READ` modes (`ADDR`, `TIME`), not `CALL`s. `fold(init, step for x in xs)` takes a comprehension-shaped argument: it is the loop plus an accumulator slot.
3. **Reads of cells that are not an entity's property** (`instances`: the class list; `referencing`: the reverse references; `near`: the vectors; `sql`; `meta`/`structure`) are host functions that record a *different cell kind*. They stay `CALL`s whose callee carries the flag `reads(<cell kind>)`; the recorder is unchanged.
4. **`match`** (the Cypher-shaped pattern, `Node::Match`) is its own evaluator: it walks candidates by `instances`/`referencing` with a `where`, `order by`, `skip`, `limit`, aggregates. In v1 it is **one instruction**, `MATCH spec`, with the pattern spec in the pool and its inner expressions as sub-chunks. Compiling it to loops is possible and large (about the size of `ev_match`, `expr.rs:2016`, 120 lines).
5. **`APPLY`, `eval(entity, text)`, `SUPER`** run other code at run time: `CALL` with a callee flagged `writes` and `compiles`: `eval`/`APPLY` call the compiler on the text (a runtime text is the model's output), `SUPER` calls the chunk of the layer below. So the compiler stays linked in the engine and in the page.
6. **`READ` is not always pure**; whether it records depends on its operand (entity or not). That is the engine's rule today (uniform access, `d.k` is `d['k']`); it only has to be said.

### 3.5 Setters, `WHEN` arms, layers

- **A setter is one chunk**: the `WHEN` arms are `JARM` chains over the arm bodies (the first true arm runs, only it), a `LET` is `STORE`, a `FOR` is `ITER_BEGIN`/`ITER_NEXT` without `ITER_PUSH`, a write is `WRITE`. `ALWAYS` is an arm with no condition.
- **Atomicity and refusal stay in the host.** `WRITE` calls a host trait (`Round::write(target, prop, value, at)`, `birth`, `kill`) that is today's `run_writes` write path: the work queue, the `Undo` log, the declared-write check, the refused receipt. The VM adds no state of its own. Today a refused write ends the setter run and the `Undo` undoes it; `eval(text)` as the right of a write records the receipt and goes on: the host's answer (`Continue` or `Abort(reason)`) carries which.
- **The JSON round trip between statements** (`Item::Val(J)`) normalises a value (`to_json` then `from_json`: an Error becomes a null with the kind in `Core.why`, a reason survives only through `nested_nulls`...). A chunk that keeps `V` in slots would differ where that is not the identity. So `STORE` into a setter's local keeps the round trip, as a flag on the instruction, until the differential test over setters says it can go. (Hard part, below.)
- **A layered getter** (`layers`: the first arm whose `WHEN` holds, across the packs) is one chunk per definition with the arms in order, and `Why` needs the arm index: the debug table names which arm and which pack each instruction range came from.
- **Schedules** (`offset ... after`, `every`, cron) are not instructions; section 4 says why and what the cursor is.

### 3.6 Encoding (proposal, not approved)

- A chunk: header (version, flags, root names, slot count, the schedule line as text), the instruction stream, three pools (constants, names, keysets), the debug table. Versioned so a stored chunk of another version is dropped and recompiled from text, not migrated.
- Instructions: one opcode byte then LEB128 operands, jump targets absolute (measured 2.14 B/instruction). In memory the runner uses a decoded `Vec<Instr>` (12 bytes each in the prototype, an enum). The compact form is for a store or the wasm page; the text stays the source of truth.
- Wasm-friendly: no pointers, no platform types, no recursion in the runner (the runner is a loop; the tree walk recurses and has a depth guard, `EVAL_DEPTH_MAX = 256`; the parser's nesting limit, `NEST_MAX = 64`, already bounds what compiles, so the guard cannot trip on parsed input and the message `nested more than 256 deep` goes).

### 3.7 The debug table

Per instruction, a source span (line and column in the definition's own text, delta-encoded), plus: the slot names (what `Why` prints as locals, `eval_locals`), the origin (pack, class, property, arm), and *structure regions* (`and`, `or`, `if`, `comprehension`, `arm`) for the printer. A reasoned error then points at the text the author wrote, in c1f or, through the transpiler, in the Python the model wrote.

### 3.8 The step budget

*1 instruction = 1 step* (the brief). Against today's node counting it is **1.03 over the corpus and 1.23 to 1.46 on comprehensions** (measured): a loop-heavy getter reaches 100,000 earlier by about a quarter to a third. Three ways, for the operator to choose, none decided: (a) keep the limit as it is and accept it; (b) count the loop-control instructions (`ITER_NEXT`, `ITER_PUSH`, `J`) as zero, which makes the counts equal the tree's for comprehensions (not measured on the whole corpus); (c) a new limit *(proposal, not approved: none)*. A native builtin stays one step. Tests that assert exact steps (`eval_stats_1143`: `(calls, ns, wait_ns, steps) == (4, 4000, 40, 28)`, `r.steps >= 75`) change with the choice.

## 4. Time

Source: `docs/time.md` (in the babyseat repository) and the operator's notes of 2026-12-28. Built: the schedule line, `time()`, `time(ref(...))`, `ref()`, `cron_next`, the `Future` entity (a pack over the cron peer). Everything else below is the design and is **unbuilt**; the page itself marks the other future entries and the what-if run **open**.

### 4.1 Where the time is: a cursor, and an operand

- **The cursor** is the time the running chunk lives at. The host sets it when it starts the chunk and the chunk reads it as a root (`clock`; `time()` is its read). It is *now* on a live round, the armed second for a scheduled definition (`offset 4s after A` runs with the cursor at A+4s), and the sought time in a read-only view. No instruction reads the wall clock: the host injects the cursor, so a replay that injects the journal's times runs the same chunk to the same values (determinism, below).
- **`offset` is metadata, not an operand.** It is per definition, it arms one absolute second before any instruction runs (the planner getter evaluates its anchor and arms the timer), and what it changes is the cursor for the whole run. A getter with `offset N before A` (refused today: *reading the past is not built yet*) is the same chunk run with its cursor at A−N: every default time operand is then in the past. The anchor expression is its own small chunk, evaluated by the planner.
- **`READ` and `WRITE` carry a time flag.** Unset: the cursor. Set: the time is on the stack above the operands (`READ(entity, prop, at)`, `WRITE(entity, prop, value, at)`). The explicit form is what `at(ref, tm)`, `seek` and a prediction's deadline compile to. Other cells (`instances`, `referencing`, `near`) take the cursor too: `instances('X')` in the past is the class list then.

### 4.2 How the dependency record changes

Today a read records `(eid, prop)` and any write to the cell marks the reader. With a time, the record must say **which time was read**, so a write dated before or at that time invalidates it and a write after it does not:

- A **live read** (time = the moving now) records exactly what it records today: any write marks it. *No extra bytes* (the live case stays implicit).
- A **fixed read at t** records `(eid, prop, t)`. A write with effective time `<= t` marks it (this includes a write that arrives late with an earlier `ts`: the journal's order does not follow its timestamps, `docs/time.md`); a write with time `> t` does not. A change of the reading definition's text always marks it (the log is folded through the new getter again, `docs/time.md`, "Three layers").
- A **future read at t > now** records `(eid, prop, t)` too, and is marked by every write with effective time `<= t`, which includes every live write (its time is now) and every held future write dated up to `t`; cancelling a held write marks it.
- `time(ref(this.p))`, the one temporal read that exists, is the precedent: the engine already keeps a second dependency kind per cell (`\0changed:<prop>`) so that the reader depends on the change time and not on the value. A time-qualified read generalises it.
- *Cost:* `fields.deps` and `fields.reads` are the largest tables of the seat (about 60 MB of the diagnostic run in section 2). Only fixed and future reads carry the extra time, in a side table keyed like the row; the live rows grow by nothing *(proposal, not approved)*.

### 4.3 A held future write

A `WRITE` whose time is later than the cursor is **not applied**: it appends `Held { at, seq, eid, prop, value, writer }` to an ordered set keyed `(at, seq)`, the same shape as `Fields.timers` (`BTreeSet<(second, entity, planner)>`), which today holds armed seconds, not values. When the clock reaches `at`, the host applies it as an ordinary write with time `at` (journalled as `Line::Write { ts: at, .. }`) and drops it from the set. A **future read** at `t` is the live value with every held write dated `<= t` folded over it **in a read-only overlay** (layers over the map, not a copy of the graph); it fires no setter and runs no effect: that overlay is the "second read-only host" `seek` needs. A prediction is then a getter that reads its observation with a deadline: pending (a null with reason `Pending`) until observed, the verdict at its deadline. *(Representation proposed here; `docs/time.md` leaves it open.)* The built `Future` entity is a held write with an entity around it (`state`, cancel, the cron peer for the timer); it would become one holder of such a set, not a second mechanism, if this is decided.

### 4.4 What exists, and what is missing (cliffvm 0.8.9)

Has: `Line::Born/Write { ts, .. }` in the journal; `Host::replay` (`host.rs:733`), whose `inject_write(ts, ..)` is the **only** write path with an explicit time, and it is the replay path; `Core.changed[entity][prop]` = the time of the last change of each cell (and the stored row's `changed` map); `<entity>.updated`; `World::changed_at`; the cursor threaded as `now: f64` through `run_writes` and bound as `clock`; the injectable clock; `Sched` and the planner getters; `time()`, `ref()`, `cron_next`.

Missing (unbuilt): the **time index** over the journal (`docs/time.md` reports its own measurement, not repeated here); any per-cell *history* in memory (only the last change time is kept); `at(ref, tm)`, `after(tm, ref)`, `before(tm, ref)` (**name clash:** `before(text, sep)` and `after(text, sep)` are existing text builtins, used 145 and 144 times in the shipped packs, measured), so the temporal forms need other names; the read-only overlay / `seek`; held future writes; a *live* write with an explicit time (only replay injects one); a guarantee that the journal's order follows its timestamps; journalled effect receipts (derived today).

## 5. Keeping the engine's behaviour exactly

| behaviour | how the design keeps it | evidence |
|---|---|---|
| dependency recording and its order | the recorder is the `World`; `READ`/`CALL` issue the same `World` calls in the same order; operands are evaluated left to right as in the tree | measured: 0 of 5,823 texts differ over 8,581 reads |
| short circuit | `JAND`/`JOR`/`JIF`/`JARM` skip the arms the tree skips, so their reads are not made | the same measurement |
| buffered writes, refused-write undo | `WRITE` is a host call to today's path; the `Undo` log is untouched | **not measured**: the prototype has no setters |
| null with a reason, Error as an answer | callee flags and the shared helpers (`null_of`, `first_error`) | 1,472 error outcomes identical, with the same texts |
| step-budget error | the same `Budget`, charged per instruction; the count differs (3.8) | measured ratio |
| deterministic replay | no clock instruction; dicts are ordered `Vec`s as today; the cursor is injected | by construction; the replay suites run on it |
| restart of an evaluation | `Core::eval` re-runs a whole evaluation when a read faulted a stored entity in (`fault_now`); a chunk is pure and restartable | by construction |
| parallel getters | chunks are immutable and shared (`Arc`); the runner owns its stack | by construction |
| the JSON round trip between a setter's statements | kept as a flag on `STORE` until a differential test over setters proves it can go | **hard part, not measured** |

Hard parts, ranked: (1) setters (the JSON round trip, `APPLY`'s runtime compile, `SUPER`, the receipts); (2) the step-count change; (3) `match`; (4) printing back (below).

## 6. Transpiling in and out

- **In.** Both front ends end at the same tree: c1f text parses to `Node`; the Python front end (`docs/python-c1f.md`) maps Python to c1f and so to the same `Node`. One compiler, tree to chunk. Reasoned errors keep positions in the model's Python because the transpiler owns that mapping; the debug table adds the position in the chunk's own source.
- **Out.** *Printing from the tree* needs nothing from the bytecode: the engine keeps the text (the source of truth: models read and write text, `Getter:` entities show it), and the Python printer prints from the tree or from the text. *Decompiling bytecode* is possible because the compiler emits only five shapes (`and`, `or`, `if`, comprehension, arm) and the debug table tags their regions; but it recovers **less** than the tree: comments, layout and the written form of a literal are not in the tree either (the parser drops them), and local names come only from the debug table. There is no expression printer in the engine today (`Node` has no `Display`; the Python printer in the transpiler is the first one, not checked here). So bytecode is a *target*, not a print source: printing never goes through it.
- **The tree stays.** `infer.rs`, `Node::classes()` and the printer need it. Bytecode is a second form beside the tree, not a replacement of it; that doubles what must agree and is why the differential test is the safety net.

## 7. Borrow a VM? A checklist

Candidates: (a) our own Rust VM, an instruction set modelled on Lua 5.4's register form; (b) an embedded Lua VM (`piccolo`, pure Rust with fuel; `mlua`, C Lua), entities as metatable objects (`__index` = recorded read, `__newindex` = round-buffered write); (c) WebAssembly (`wasmi`, `wasmtime`), reads as host imports, with the dynamic value runtime it would need on top. The JVM was also suggested: out for an in-process Rust engine and for the page build, *not checked further*.

Crate state, from crates.io on 2026-12-28 and the crates' own READMEs (*checked*):

| crate | version, last update | downloads | what its README says that matters |
|---|---|---|---|
| `piccolo` | 0.3.3, 2024-06-16 (two and a half years old) | 132 thousand | "Stackless Lua VM implemented in pure Rust"; "expect frequent pre-1.0 API breakage"; an `Executor::step(fuel)` measured roughly in VM instructions; memory tracking; the `string`, `table`, `os`, `io` libs missing or sparse; its bytecode "in several ways worse than PUC-Rio's" |
| `mlua` | 0.12.3, 2026-11-22 | 11.2 million | bindings to C Lua 5.1 to 5.5 and Luau; `vendored` builds the C source; Lua and Luau support `wasm32-unknown-unknown` **with a WASI C runtime** (WASI SDK); "contains a huge amount of unsafe code" |
| `wasmi` | 2.0.6, 2026-12-11 | 34 million | an interpreter, `no_std`, "built-in support for fuel metering", "simple, correct and deterministic execution", audited twice |
| `wasmtime` | 52.0.1, 2026-12-22 | 54 million | the JIT runtime; as a **host inside wasm32**: *not checked* |

Checklist (a = own VM, Lua-register layout; b1 = `piccolo`; b2 = `mlua`/C Lua; c = `wasmi`):

| requirement | (a) own | (b1) piccolo | (b2) mlua | (c) wasmi |
|---|---|---|---|---|
| dependency recording on reads | the `World`, unchanged: measured identical | `__index` on entity userdata: a Rust callback per read, works; entity proxies per read unless cached | the same, through the C API; the same callback cost | a host import per read; works |
| short circuit | jumps | native `and`/`or`, but Lua's truthiness differs (`0`, `""`, `[]` are true): each condition needs a `truthy()` call; the Error-as-answer rule needs wrapping | the same | structured control flow (`br_if`); the Python truthiness is ours to write in the runtime |
| buffered writes + refused-write undo | the host `Round` | `__newindex` calls the host; works | the same | host import; works |
| null with a reason, Error values | `V` as today | Lua `nil` carries no reason: our own null and Error as userdata with metamethods; arithmetic on `nil` needs a metatable on the nil type; every value ends up wrapped, so the VM's value model is bypassed | the same (`debug.setmetatable` on nil is possible in C Lua) | wasm has `i32/i64/f32/f64` only: strings, lists, dicts, nulls with reasons are a value runtime we write (in wasm or behind handles in the host) |
| time operand | an operand flag | a method form (`e:at(t).prop`) or a second metamethod; no syntax for it | the same | an extra import argument |
| deterministic replay, dict order | ordered `Vec` as today | `pairs` order depends on the table's hasher: *not checked* (piccolo uses `hashbrown` raw tables); needs an ordered table | PUC Lua's `pairs` order is hash order and string hashes are seeded: *not checked on 5.5*; needs an ordered table | deterministic by its README; order is whatever our runtime does |
| step budget / fuel | instruction count, exact, ours | `Executor::step(fuel)`, *checked*; units are Lua instructions; we re-make the message | an instruction-count hook exists in Lua; *not checked on mlua's docs* | built-in fuel, *checked*; units are wasm instructions |
| wasm page build | the library already builds without default features (`build-web.sh`); prototype *not built for wasm32* | pure Rust; its blog has a live REPL; wasm32 build *not checked* | needs the WASI SDK and a WASI C runtime (README, *checked*): a new toolchain in `build-web.sh` | `no_std`; wasm32 build of wasmi itself *not checked* |
| `x86_64-unknown-linux-musl` build | the engine builds there (done 2026-12-28 with zig cc wrappers) | pure Rust, expected yes, *not checked* | C source compiled by `cc`: the same toolchain failed to link `graphlink-bridge` (`ring`, C and asm) on 2026-12-28, so a C dependency is a *known risk here* | pure Rust, expected yes, *not checked* |
| memory per compiled getter | measured: about 930 B/text in memory (12-byte instructions + pools), 115 B/text encoded | *not measured* | *not measured* | *not measured*; a module per definition cannot be edited, so a pack load that changes one getter recompiles a module; instances carry linear memory (page-granular): *not checked* |
| embedding effort | the prototype subset (95% of the texts) is 330 lines; the whole compiler, runner, encoder, debug table and harness: about 2,500 to 3,500 lines *(estimate, proposal, not approved)* | small API, but the value model, proxies and two front ends on top: more than (a) *(estimate)* | the same, plus a C dependency | an assembler for the module, a full value runtime, every builtin as an import: the most *(estimate)* |
| front ends (Python and c1f) | both reach the tree, one compiler | c1f → Lua source (a third language) → bytecode, or Python → Lua directly: one more translation, and errors pass through it | the same | c1f → wasm bytes through an encoder; error positions through a source map |
| printing back out | from the text or the tree; decompiling possible with the debug table | from the kept source; no decompiler | no decompiler in the crate (*not checked*) | `wat` printing exists, meaningless for c1f |
| maintenance | ours | last release June 2024 | active | active |

**Reading the table.** What the engine needs from its VM is *value-model* semantics (null with a reason, Error as an answer, Python truthiness, ordered dicts, a time operand, recorded reads). A borrowed VM supplies dispatch, closures and a collector, none of which c1f uses (no closures; values are owned), and brings its own value model that we would rebuild on top through metamethods or imports. Measured: dispatch is about 5% of a real getter.

## 8. Migration path (every step testable, behaviour identical)

1. **Tests first.** Promote the prototype's differential harness to `tests/`: for every getter, `WHEN` and write value of every shipped pack, evaluate on the tree and on the chunk against a pure world and a recording world; compare the value, the error text and the **sequence of reads**. Extend it to setters: run both on a recording `Round` and compare the writes, the receipts and the `Undo` effect. The existing suites that call `expr::eval`/`evaluate_json` (14 files) run on both evaluators.
2. **The compiler** for every `Node` kind (`match` as one instruction), the runner, the callee table, the encoder, the debug table. Chunks are held by the definition (`Arc` next to its text), not found by hashing the text: this also removes the 4,096-entry cache clear and the per-evaluation lookup, and could be done for the tree alone.
3. **The switch**, one commit, after the differential passes: getters and `WHEN` conditions first, then setters (`run_writes` becomes the runner plus the `Round` trait). The tree evaluator (`ev_*`, about 900 lines) is deleted in that commit; no permanent flag. The tree stays for `infer.rs` and the printer.
4. The step-count decision (3.8) is made before the switch, not after.
5. Then the time operand, as a separate design decision, on top.

## 9. Cost, and what breaks *(estimates, proposal, not approved)*

- About +2,500 to +3,500 lines (compiler 700, runner 600, callee table and the builtin ids 300, encoder/decoder 250, debug table 150, `Round` trait and setter chunks 400, tests 800 to 1,000), minus about 900 (`ev_*`) and about 200 (`run_writes`): net about +1,500 to +2,500.
- Breaks: tests that assert exact step counts and the 12 test files that mention the budget; the error text `nested more than 256 deep`; `eval_locals`/`Why` (needs the debug table); `Cache` and `lazy_parsed` (`vm.rs:1445`); the stats' `steps` column changes meaning.
- Does not change: the memory of the dependency rows, the cost of reads and clones, `sort_by` and the other builtins.

## 10. Recommendation

1. **Not for speed.** The measured gain on a real getter is about 5%, on tiny evaluations a loss; only arithmetic loops gain 20 to 25%.
2. **Worth doing if the operator wants one executable form** that the c1f and Python front ends, the time operand, `seek` and instruction-level fuel all target, and about 40% less code memory. For that: **(a), our own Rust VM**, a stack machine of the 15 instruction kinds above, built behind the differential test, the tree kept for analysis and printing. A Lua-5.4-style register layout can replace the stack layout later if the instruction count ever matters; the kinds do not change.
3. **Not Lua, not wasm** (reasons in section 7): the work they save is the work we do not have (dispatch), the work they add is rebuilding our value model on theirs, and `piccolo` is two and a half years without a release while `mlua` brings a C toolchain into the musl and wasm builds that already hurt once.
4. **The cheap step that gets part of it now, with no bytecode:** hold the parsed tree in the definition instead of finding it by text in a cache that clears at 4,096 entries. The per-evaluation fixed cost outside the nodes is 141 ns of 350 ns in the measurement (the cache lookup and the env map together; not split).

## Not measured, not checked

Not measured: an end-to-end seat run; the setters (the prototype covers expressions only); roots as slots; builtin ids; a register layout; the wasm build; memory of a Lua or wasm alternative; the speed of `piccolo`, `mlua` or `wasmi` on our values. Not checked: `wasmtime` as a wasm32 host; `piccolo`/`wasmi` builds for wasm32 and musl; `mlua`'s instruction-count hook on its own docs; `pairs` order in `piccolo` and in Lua 5.5; the JVM beyond its being a separate runtime.
