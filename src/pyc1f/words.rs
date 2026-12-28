//! The words of every refusal (docs/python-c1f.md): terse and factual, what the engine cannot take and the rewrite that works. They are the only teaching
//! the model gets from the transpiler; the operator approves them.

pub fn import(m: &str) -> String {
    match m {
        "datetime" | "time" | "calendar" | "dateutil" | "pytz" | "zoneinfo" => format!("no module {m} is loaded. The time is clock, in seconds."),
        "random" | "uuid" | "secrets" => format!("no module {m} is loaded. A value that differs between runs cannot be replayed: derive it from self.eid."),
        _ => format!("no module {m} is loaded."),
    }
}
pub fn while_() -> String { "a while loop has no end the engine can replay. Use for x in <list>, or a getter that recomputes when what it reads changes.".into() }
pub fn try_() -> String { "a failure is a value, not an exception. A getter returns Error('why'); the failure lands in failed.".into() }
pub fn with_() -> String { "a setter's writes land together or not at all. Write the body without with.".into() }
pub fn lambda() -> String { "there are no function values. Use a comprehension [f(x) for x in xs], or sort_by(rows, 'key', False).".into() }
pub fn global() -> String { "there is no module state: state is the properties of an entity. Write self.<prop>, or read a getter.".into() }
pub fn async_() -> String { "nothing waits or yields. A getter recomputes when the value it reads arrives.".into() }
pub fn async_yield() -> String { async_() }
pub fn match_() -> String { "there is no match statement. Use if / elif / else.".into() }
pub fn break_() -> String { "there is no early exit from a for. Filter the list: for x in [x for x in xs if c].".into() }
pub fn assert() -> String { "there are no assertions. A getter returns Error('why') when the value is wrong.".into() }
pub fn del() -> String { "del removes nothing here. delete(<entity id>) removes an entity.".into() }
pub fn chain() -> String { "one target for each assignment. Write one line for each.".into() }
pub fn one_name_loop() -> String { "a loop variable is one name. Read the parts of an item as x[0], x[1].".into() }
pub fn class_keyword() -> String { "a class takes no keyword arguments.".into() }
pub fn star_param() -> String { "a method takes plain parameters: self, and a setter's value.".into() }
pub fn param_default() -> String { "a parameter has no default.".into() }
pub fn operator(o: &str) -> String {
    match o {
        "%" => "% is not an operator here. The remainder of a by b is a - Int(a / b) * b.".into(),
        "//" => "// is not an operator here. Int(a / b) drops the fraction.".into(),
        "**" => "** is not an operator here. A power is a repeated product (a * a).".into(),
        "@" => "@ is not an operator here. The dot product of two vectors is dot(a, b).".into(),
        o => format!("{o} is not an operator here. Use and, or, not for flags."),
    }
}
pub fn unary(o: &str) -> String { if o == "+" { "a unary + is not an operator here. Write the value itself (5, not +5).".into() } else { "~ is not an operator here. Use not for a flag.".into() } }
pub fn starred() -> String { "* and ** are not available in a call. Arguments are positional.".into() }
pub fn walrus() -> String { "no := here. Write a local on its own line.".into() }
pub fn comp_shape() -> String { "a comprehension has one for.".into() }
pub fn generator() -> String { "a generator is not a value. Write [ ... ] for a list.".into() }
pub fn dict_comp() -> String { "no dict comprehension. A dict is built from literal keys: {'a': v}.".into() }
pub fn set() -> String { "no set. A list [a, b]; distinct(xs) drops the repeats.".into() }
pub fn ellipsis() -> String { "no ... here.".into() }
pub fn fstring_spec() -> String { "a hole of an f-string is an expression alone: no format part. Write the value with str(x).".into() }

pub fn base() -> String { "a class has no base but Phase, BaseModel or Entity.".into() }
pub fn no_decorator() -> String { "a method needs a decorator: @property for a getter, @on_set('prop') for a setter.".into() }
pub fn unknown_decorator(n: &str) -> String { format!("no decorator @{n}. The decorators are @property, @lazy, @cached, @on_set('prop'), @on_write('prop'), @on_append('prop'), @on_load('prop'), @every('10m'), @offset('4s', after='expr').") }
pub fn field_validator() -> String { "@field_validator checks before a write and returns the value; a setter reacts after the write. Use @on_set('prop').".into() }
pub fn both_kinds() -> String { "a method is a getter (@property) or a setter (@on_set), not both.".into() }
pub fn decorator_args(d: &str) -> String { format!("@{d} takes {}.", match d { "on_set" | "on_write" | "on_append" | "on_load" => "the property name as a text: @on_set('prop')", "every" => "a duration or a cron text: @every('10m')", "offset" => "a duration and the anchor: @offset('4s', after='expr')", _ => "its arguments as texts" }) }
pub fn getter_param() -> String { "a getter takes self only.".into() }
pub fn setter_param() -> String { "a setter takes self, and at most one more parameter: the value written to the property.".into() }
pub fn first_param() -> String { "a method's first parameter is self.".into() }
pub fn return_in_setter() -> String { "a setter writes; it returns nothing. Write self.<prop> = <value>.".into() }
pub fn write_in_getter() -> String { "a getter reads; a write belongs in a setter (@on_set('prop')).".into() }
pub fn stmt_in_getter() -> String { "a getter holds locals and a return: name = value, then return value.".into() }
pub fn no_return() -> String { "a getter ends with return <value>.".into() }
pub fn nested_if() -> String { "an arm of a getter is one expression. Write the inner if as a if c else b.".into() }
pub fn if_in_for() -> String { "a for body holds writes only. Filter the list: for x in [x for x in xs if c].".into() }
pub fn after_if() -> String { "an if/else ends a setter. Move what follows into each branch.".into() }
pub fn before_if() -> String { "an if/else is a setter's whole body. Put what comes before it into each branch.".into() }
pub fn nested_if_setter() -> String { "a setter has one if / elif / else, and its branches hold writes. Write a condition inside a value: a if c else b.".into() }
pub fn type_unknown(t: &str) -> String { format!("no type {t}. The types are str, float, bool, dict, Any, list[T], Ref[T], or a class name.") }
pub fn dict_key() -> String { "a dict key is a text literal: {'name': v}.".into() }
pub fn field_default() -> String { "a field has no default: it is set by a write. A getter gives a fixed value: @property, return it.".into() }
pub fn class_body() -> String { "a class holds fields and methods only.".into() }
pub fn method_body() -> String { "a method holds statements only: no def or class inside it.".into() }
pub fn module_body() -> String { "a module holds classes only.".into() }
pub fn expression_alone() -> String { "an expression alone does nothing here. A statement writes: self.x = v.".into() }
pub fn constructor_in_expression() -> String { "a constructor is a statement: Case(<id>, name=value).".into() }
pub fn kwargs() -> String { "arguments are positional: f(value), not f(name=value).".into() }
pub fn slice() -> String { "a slice is not an expression here. head(x, n) is the first n, tail(x, n) the last n.".into() }
pub fn format_() -> String { "no format(). Join texts with +, and str(x) for a value.".into() }
pub fn mutation() -> String { "a value is never changed in place. self.items += [x] appends to a property; concat(xs, [x]) makes a new list.".into() }
pub fn method(m: &str) -> String { format!("no method {m}(). The engine calls functions: f(x), not x.f().") }
pub fn directive(n: &str) -> String { format!("{n}(...) takes text arguments.") }
pub fn property_in_id(id: &str, prop: &str) -> String { format!("the property is not part of the id. entity('{id}').{prop} reads it, entity('{id}').{prop} = <value> writes it.") }
pub fn entity_assign(id: Option<&str>, prop: Option<&str>) -> String { format!("entity() takes one id; a property is written by assignment: entity('{}').{} = <value>.", id.unwrap_or("Class:key"), match prop { Some(p) => p.to_string(), None => "<prop>".to_string() }) }
pub fn decorator_id(d: &str) -> String { format!("@{d} names a property of this class, as in @{d}('situations'); an id is read in the body with entity('<id>').") }
pub fn arity(f: &str, n: &str) -> String { format!("{f}() takes {n}.") }
pub fn aug(o: &str) -> String { format!("{o}= is not an assignment here. Only += appends to a property.") }
pub fn target() -> String { "a write names its target: self.x = v, entity('Class:key').x = v.".into() }

/// a Python builtin the engine has another form for
pub fn py_builtin(f: &str) -> Option<String> {
    Some(match f {
        "int" | "float" => format!("no {f}(). num(x) reads a number from a text."),
        "sum" => "no sum(). fold(0, [acc + x for x in xs]) adds a list.".into(),
        "sorted" => "no sorted(). sort_by(rows, 'key', False) orders a list of dicts.".into(),
        "range" | "enumerate" | "zip" | "reversed" => format!("no {f}(). A for statement loops over a list."),
        "any" => "no any(). len([x for x in xs if c]) > 0 tests a list.".into(),
        "all" => "no all(). len([x for x in xs if not c]) == 0 tests a list.".into(),
        "map" | "filter" => format!("no {f}(). A comprehension [f(x) for x in xs if c] does it."),
        "set" | "frozenset" => "no set(). distinct(xs) drops the repeats.".into(),
        "type" => "no type(). x is Kind tests a kind.".into(),
        "print" | "pprint" | "exit" | "quit" => format!("no {f}(). A class has no output but its properties."),
        "open" => "no open(). read(path) reads a file.".into(),
        "input" => "no input(). A class reads properties.".into(),
        "getattr" | "setattr" | "hasattr" | "delattr" => format!("no {f}(). A property is read as x.name or x['name'] and written as x.name = v."),
        "exec" | "compile" | "__import__" | "globals" | "locals" | "vars" | "dir" | "id" | "hash" => format!("no {f}()."),
        _ => return None,
    })
}

/// the nearest names of the engine's functions (a few edits away), for "Did you mean"
pub fn near(f: &str, names: &[&str]) -> Vec<String> {
    let max = (f.chars().count() / 4).max(1);
    let mut v: Vec<(usize, &str)> = names.iter().filter(|n| n.chars().next().map_or(false, |c| c.is_lowercase())).map(|n| (edit(f, n), *n)).filter(|(d, _)| *d <= max).collect();
    v.sort();
    v.into_iter().take(3).map(|x| x.1.to_string()).collect()
}
fn edit(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = d[0];
        d[0] = i;
        for j in 1..=b.len() {
            let t = d[j];
            d[j] = (d[j] + 1).min(d[j - 1] + 1).min(prev + usize::from(a[i - 1] != b[j - 1]));
            prev = t;
        }
    }
    d[b.len()]
}

/// the nearest known names for a property written that nothing defines: a few edits away, or one the written name starts with or is the start of (`chat_ref`: `chat`)
pub fn near_names(n: &str, names: &[&str]) -> Vec<String> {
    let max = (n.chars().count() / 4).max(1);
    let mut v: Vec<(usize, &str)> = names.iter().filter(|k| k.chars().next().map_or(false, |c| c.is_lowercase()))
        .filter_map(|k| { let d = edit(n, k); let pre = k.len() >= 3 && (n.starts_with(*k) || k.starts_with(n)); (d <= max || pre).then_some((if pre { 0 } else { d }, *k)) }).collect();
    v.sort();
    v.dedup();
    v.into_iter().take(3).map(|x| x.1.to_string()).collect()
}

pub fn unknown_property(n: &str, near: &[String]) -> String {
    let base = format!("no property {n}: nothing in this class or its bases defines it.");
    if near.is_empty() { base } else { format!("{base} Did you mean {}?", near.join(", ")) }
}

pub fn unknown_name(n: &str, near: &[String]) -> String {
    let base = format!("no name {n}: a name is a local, a parameter or a loop variable; the class's own properties are self.<name>; entity('<id>') reads any other entity.");
    if near.is_empty() { base } else { format!("{base} Did you mean {}?", near.join(", ")) }
}

pub fn text_entity(x: &str, n: &str) -> String { format!("self.{x} is a text, not an entity. entity(self.{x}).{n} is the entity's property.") }

/// a field the class declares that nothing in it reads: the model fills it in for a run and no setter acts on it
pub fn field_unread(f: &str, id: Option<&str>) -> String {
    let base = format!("field {f} is never read: an @on_set('{f}') acts on what the model fills in");
    match id { Some(i) => format!("{base}, e.g. entity('{i}').<prop> = self.{f}"), None => base }
}

/// an `entity('<text>')` whose text is no id (it has no `Class:key` shape) and names no entity
pub fn no_such_entity(near: Option<&str>) -> String {
    let base = "no such entity: an id is Class:key or ns::Class:key.".to_string();
    match near { Some(n) => format!("{base} Did you mean entity('{n}')?"), None => base }
}

/// an `entity('Class:key')` of a class that does not exist
pub fn no_such_class(class: &str) -> String { format!("no such class {class}: no entity of it exists or can be born.") }
