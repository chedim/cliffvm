# Python and c1f: a two-way transpiler (#1143)

Status: **built in `src/pyc1f.rs`**. Operator, 2026-12-28: "build a 2-way python/cliff transpiler ... mapping c1f onto python features ... in front of the model and transpile model's python into c1f as you go ... properly indicate reasoned compilation errors".

c1f stays the engine's language and the packs stay c1f. The transpiler sits in front of the model: what the model is SHOWN (a getter, a setter, a class, a case source) is `c1f_to_python`, what the model WRITES is Python, and `python_to_c1f` makes the c1f text the engine loads. Rust is only the host; the behaviour is the mapping below.

## The two functions

| function | in | out |
|---|---|---|
| `pyc1f::c1f_to_python(src)` | a pack's c1f text | Python text; `Err` when the c1f does not parse |
| `pyc1f::python_to_c1f(src, &Options)` | Python text | `Out { c1f, lines }` (`lines[i]` is the Python line of c1f line `i + 1`, 0 for a derived line), or the list of `Diag`s |
| `pyc1f::render(&Diag)` | one refusal | the one-line text the model reads |
| `pyc1f::engine_error(msg, &lines)` | an engine refusal of the c1f (`line N: ...`) | the same text with `line N` of the model's Python |

Builtins for packs: `py_to_c1f(text)` (the c1f text, or an `Error` VALUE whose reason is the rendered refusals, one per line: read it in a comprehension, `[... for r in [py_to_c1f(t)]]`, and it is a value, not a failure) and `c1f_to_py(text)`. A third, `py_error(python, message, header)`, is `engine_error` for a pack that writes the c1f it made behind `header` lines of its own (`PACK`, `IMPORT`): the engine's refusal `message` with each `line N` the line of the Python.

`Options { pack, version, imports, functions, known }` (`known`: the names of the bases' properties, `None` = not checked): when `pack` is set the transpiler writes the `PACK <name> <version>` and `IMPORT <pack> <major>` lines; the model's text never carries them. A Python text that carries the module-level directives below keeps its own.

## Parser

A small hand-written parser of the Python subset below, not a crate. Reasons: every refusal must be in the transpiler's own words with the position in the model's text, a crate gives a syntax tree for all of Python that has to be refused node by node anyway, and it adds no dependency to the engine or the wasm build. (A Rust Python parser crate was not tried.)

## What maps to what

A **module** is one pack. A **class** is a block of one pack's definitions of a class; a class may be opened again, and the transpiler keeps the order.

| c1f | Python |
|---|---|
| `Class.prop getter: e` | `@property` `def prop(self): return e` (`@computed_field` is the same) |
| getter arms `WHEN c: a` / `ELSE WHEN c: b` / `ELSE: d` | `if c: return a` / `elif c: return b` / `else: return d`; `if c: return a` then more statements: the rest is the `else` arm |
| a getter block: `name = e` lines, then the value | `name = e` statements, then `return value` |
| `X.f lazy getter:` / `lazy cached` | `@lazy` / `@lazy` `@cached` above `@property` |
| `Class.prop on-setter name:` | `@on_set('prop')` `def name(self): ...` (`-` in the name is `_`) |
| `on-write` / `on-append` / `on-load` | `@on_write('prop')` / `@on_append('prop')` / `@on_load('prop')`; `Class.prop[k] on-write`: `@on_write('prop', key='k')` |
| the value written to `prop` in a setter | `self.prop`; a second parameter `def name(self, v)` is `v` = `self.prop` |
| `WHEN c:` / `ELSE WHEN c:` / `ELSE:` / `ALWAYS:` | `if c:` / `elif c:` / `else:` / the statements of the function body |
| `this` | `self` |
| `target.field = e` | `target.field = e` |
| `target.field += e` | `target.field += e` |
| `name = e` (a local) | `name = e` |
| `FOR v IN list:` | `for v in list:` (the body is writes) |
| `Goal:board`, `membrane::Chat:main` (entity literal) | `entity('Goal:board')`, `entity('membrane::Chat:main')` |
| `Chat:message[id]:response` | `entity(f'Chat:message:{id}:response')` |
| `${expr}` | `entity(expr)`; `${e}['p']` is `entity(e)['p']`, `${e}.p` is `entity(e).p` |
| `<id> = Class(a: 1)` | `Class(<id>, a=1)` as a statement; the first argument is the identity |
| `<id> = make(cls, props)` (the class and the properties given as values) | `make(<id>, cls, props)` as a statement; the first argument is the identity, `cls` is a text and `props` a dict |
| `<id> = None` (a death) | `delete(<id>)` |
| `APPLY e` | `apply(e)`; `t = eval(e)` stays `t = eval(e)` |
| `super` | `super()` |
| `membrane::llm.call = e` | `llm_call(e)` |
| `PROP Class.name: type` | in `class Class:` the annotation `name: type` (text `str`, number `float`, bool `bool`, object `dict`, any `Any`, `list of T` `list[T]`, `ref of T` `Ref[T]`, a class its name) |
| `PACK`, `IMPORT`, `NS`, `EXPORT`, `RESIDENT`, `VIRTUAL`, `MAPPED`, `VERB` | module-level calls `pack("n", "1")`, `requires("pack", 1)`, `namespace("n")`, `export("C")`, `resident("C")`, `virtual("C")`, `mapped("C", "f16")`, `verb("Class.verb(args)")`; the model writes none of them |
| `offset 4s after e` | `@offset('4s', after='e')`; `every 10m` and `every <cron>`: `@every('10m')`; the APScheduler forms `@scheduler.scheduled_job('interval', minutes=10)`, `('cron', minute='0', hour='3')`, `('date', run_date='e')` are the same lines |
| `-- text` above a definition (its doc) | `# text` above it |
| `X if c else Y`, `[e for v in l if c]`, `and or not`, `in`, `not in`, comparisons, `+ - * /`, dict and list literals | the same |
| `x == None` | `x == None` (`x is None` is accepted and written `== None`) |
| `x is Error`, `x is (A, B)`, `x is not K` | the same; `isinstance(x, K)` is accepted |
| `f(a, b)` of an engine function | the same, positional |
| an expression the printer cannot show (a `match` pattern, a block nested in an expression) | `c1f('<the expression as c1f text>')` |

Names that are Python keywords get a trailing `_` (`from_`); the transpiler removes it.

### Python habits that work

`x.lower()` is `lower(x)`; the methods `strip`, `startswith`, `endswith`, `replace`, `keys`, `get` (a dict read) and `sep.join(xs)` (`join(xs, sep)`) likewise. `x[:n]` is `head(x, n)` and `x[-n:]` is `tail(x, n)`. `x is None` is `x == None`. `isinstance(x, K)` is `x is K`. An f-string is the `+` of its texts and `str(...)` of its holes. Django-shaped reads: `Class.objects.all()` is `instances('Class')`; `Class.objects.filter(a=1, b=2)` is `[_e for _e in instances('Class') if _e.a == 1 and _e.b == 2]`; `Class.objects.get('k')` and `Class.get('k')` are `entity('Class:k')`. Imports of the modules in the list below are accepted and ignored.

### The technology list the prompt may carry (the operator approves its words)

`Pydantic, Django ORM, APScheduler`

## What is refused, and how it is said

Every refusal is `line L, col C: `<what was written>`: <why>. <the rewrite that works>`. The position is in the model's Python. The words are terse and factual; they are the only teaching. The classes:

1. an import of anything but the listed modules (`datetime`, `time`: `clock` is the time in seconds; `random`, `uuid`: a replay must give the same value);
2. `while`, `try`, `raise`, `with`, `lambda`, `global`, `nonlocal`, `async`, `await`, `yield`, `del`, `assert`, `break`, `continue`, `match`, a nested `def` or `class`;
3. a call of a name the engine has no function for (the nearest names), of `print`, `open`, `input`, `exec`, and the Python builtins that have an engine form (`int` `float` `sum` `sorted` `range` `any` `all` `map` `filter` `enumerate` `zip` `set` `type`);
4. a method that is not mapped (`x.title()`), `.append(...)` and the other mutations, `.format(...)`, `%`, `//`, `**`, a general slice;
5. a field with a default, a class base other than `Phase`, `BaseModel` or `Entity`, a getter with a parameter, a setter whose second parameter is not the one written value, a `return` in a setter, a write in a getter, a nested `if` in a getter arm, an `if` inside a `for`, statements after an `if`/`else` in a setter, a `def` without a decorator, an unknown decorator, `@field_validator` (it checks before the write and returns the value; a setter reacts after the write: `@on_set`);
6. a dict key that is not a text literal, a tuple assignment, a chained assignment, a comprehension with two `for`, a generator expression, a set, a dict comprehension, a walrus, a starred argument, a keyword argument on an engine function (arguments are positional);
7. a name nothing defines: `self.<x>` where `<x>` is no property, getter or setter of the class the model wrote, none of the names the host lists as the class's bases' (`Options.known`, the third argument of `py_to_c1f(text, known)`: the host builds it from the engine's own definitions of `Phase` and `Entity`), and none of the engine's VM-provided names (`vm::vm_provided`); the nearest known names are offered (`no property chat_ref: nothing in this class or its bases defines it. Did you mean chat?`). Also a READ of a property of a text: `self.chat.unanswered` where the getter `chat` returns one text of the form `Class:key` or `ns::Class:key` (the engine's own answer to it is "a text has no attribute"): `self.chat is a text, not an entity. entity(self.chat).unanswered is the entity's property.` A WRITE to such a text, `self.chat.report = v`, is accepted: it is the c1f target `(this.chat).report` that the shipped mentions pack writes (`(this.ask_fetch).send`) Without `known` (the one-argument builtin) the first check is not made; the second needs only the model's own text;
8. a BARE name nothing defines (with `known` given, the same switch as `self.<x>`): not a local the code assigns, a parameter (the one written value of a setter), a loop or comprehension variable, a class name (a capital letter), nor a name of the engine (`expr::RESERVED`, `acc` the value so far inside `fold`, the host's `functions`): `no name channel: a name is a local, a parameter or a loop variable; the class's own properties are self.<name>; entity('<id>') reads any other entity.`, and `Did you mean self.chat?` when a property of the class or its bases is a few edits away.
9. (with the host's answer to "is there an entity with this id", `Options.exists`; the builtin asks the engine's `meta`; no answer: not checked) a property written INSIDE an id, when the whole text is no entity and the id before the last dot is one (`Setting:chat.name` is an entity: the shipped packs key settings with a dot): `entity('membrane::Chat:main.unanswered')` (a text that is an entity id followed by `.<name>`: in c1f the same text reads that property, so the id is the part before the dot): `entity('membrane::Chat:main').unanswered` reads it and `entity('membrane::Chat:main').unanswered = <value>` writes it; a second argument, `entity('membrane::Chat:main.report', v)` (an entity function takes one id; the write is an assignment); and a decorator argument that is an id, `@on_set('membrane::Chat:main.unanswered')` (the decorator names a property of the class, `@on_set('situations')`);
10. (with `Options.exists`, the same switch as 9; the corpus round trip names none, so a shipped pack's property that another pack reads is never refused) a field the class declares (`text: str`: a slot the model fills in for a run) that nothing in the class text reads: no getter or setter mentions `self.<field>` and no `@on_set('<field>')` names it. `field text is never read: an @on_set('text') acts on what the model fills in, e.g. entity('<id>').<prop> = self.text`; the `e.g.` is built from the first entity id literal in the class and left out when the class has none;
11. (with `Options.exists`) an `entity('<text>')` whose text is an id that does not exist and cannot: a text that has no `Class:key` shape (`entity('Chat_main')`), or an id with no namespace whose class the host says does not exist (`Options.class_exists`; the classes the model's own text defines exist) and no entity of it can. `entity('Chat_main'): no such entity: an id is Class:key or ns::Class:key.`, with `Did you mean entity('membrane::Chat:main')?` when a near id (the `_` read as `:`, with a namespace the text itself writes) is an entity. An id with a namespace, or of a class that exists, is not refused: its entity may be born later;
12. an engine refusal of the c1f the transpiler made: its message, with `line N` of the Python (`engine_error`).

The exact texts are in `src/pyc1f/words.rs` and are listed in the report of #1143 for the operator.

## A pack as Python: `Pack:<name>.py`

Every Pack entity has the property `py`, the Python view of the pack, so the model edits a pack through the tools it has for any entity (`examine`, `edit`) in the language it writes.

- READ: `py` is `c1f_to_python` of the c1f the pack runs (the text the loader accepted; for an entity with no `text`, as a grant for a pack of the packs folder, the folder pack's text). It is derived by the host (writer `pack`, like `loaded` and `error`) each time the pack's `text` is written, and at once for an entity whose `text` is unset.
- WRITE: the Python goes through `python_to_c1f` with no options (the whole pack: its own `pack(...)`/`requires(...)` lines, if any, become the `PACK`/`IMPORT` lines; `known` is not given, so `self.<x>` is not checked against a base class: a pack is not a `Phase` class, and the engine's loader is the check of the pack as a whole), and the c1f it made is written to `text` by the same writer, exactly as a write to `text`: the same loading and hot reload, the `loaded`/`error`/`good_text` mirror, the `PACK` line rule, and a refused text keeps the old pack running. An empty Python unloads the pack, as an empty text.
- REFUSED: a Python the transpiler refuses sets `error` to its refusals, one per line, with `line L, col C` of the model's text, and changes nothing else (`text` and the running pack stay; `py` keeps what the model wrote, so the positions read against it). A c1f the engine refuses sets `error` to the engine's message with each `line N` made the line of the Python (`engine_error`).
- BORN: `py` in the properties of a new Pack entity (the tool `create`, `make(cls, props)`) is transpiled exactly like a write of `py`. A birth that gives both `text` and `py` is refused (`error`: give `text` or `py`, not both) and neither loads.
- FOLDER packs: a pack of the packs folder has no stored Pack entity and is not reloaded, but it is READABLE as one: `Pack:<name>` answers `text` (the c1f it runs), `py`, and `loaded` (true) from the loaded pack table (the engine's `defs` view, where `Getter:`/`Setter:` are exposed too), `meta('Pack:<name>')` lists them and `instances('Pack')` lists the folder packs with the stored ones. The view is never a row: reading stores nothing. A write to its `text` or `py` is a write to a Pack entity of that name, which replaces the file's pack as before; from then on the entity (stored, reloaded after a restart) answers and the view does not. An entity a grant made (`Pack:door_tools.privileged`) answers its own properties, `py` among them.

## Round trip

`c1f -> Python -> c1f` over every pack of `membrane/packs` and `membrane/apps` is the test `tests/pyc1f_corpus_1143.rs`: the packs are parsed (`syntax::parse_full`) before and after and compared field by field, each expression through the engine's own parser (`expr::parse`, the syntax tree compared, an entity literal and a `${'<same text>'}` read being the same read). What differs is listed here, with the reason.

Result of the run: 100 of 100 files round-trip (316 classes, 3062 getters and setters). Nothing is listed as not round-tripping. What the comparison does not cover, and what is not kept:

- the order of definitions across classes (they come back grouped by class; the order inside a class is kept);
- a comment that is not the doc of a definition (the parser does not keep it);
- `match` and a nested block expression are carried as `c1f('<text>')`; no shipped pack has either in a form the printer refuses, so the test never uses the hatch (a constructor with a computed class, `<id> = make(cls, props)`, has its own spelling, `make(<id>, cls, props)`, and is no case of it);
- a setter name that mixes `_` and `-` (no shipped setter name has a `_`);
- the host's own functions (a peer's `walk`, `grep`) are accepted only when the host names them in `Options.functions`; the corpus test names every lowercase name the packs call.

A property written with a `-` (`aria-label`) is `x['aria-label'] = v`; a computed name is `x[expr] = v` (c1f `x.[expr]`). `int` is accepted as a property type and means `number`.
