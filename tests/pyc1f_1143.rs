//! The Python / c1f transpiler (docs/python-c1f.md, #1143): each mapping of the page, each refusal's words, the model's likely wrong Python,
//! the line map back from an engine refusal, the two builtins.
use cliffvm::expr;
use cliffvm::pyc1f::{c1f_to_python, engine_error, python_to_c1f, render, Options};
use cliffvm::syntax::{self, Pack};

fn opts() -> Options<'static> { Options { pack: Some("t".into()), version: "1".into(), imports: vec![("phase".into(), 1)], functions: vec![], known: None, exists: None, class_exists: None } }

fn c1f(py: &str) -> String {
    match python_to_c1f(py, &opts()) { Ok(o) => o.c1f, Err(d) => panic!("refused: {}", d.iter().map(render).collect::<Vec<_>>().join(" | ")) }
}
fn pack(py: &str) -> Pack {
    let t = c1f(py);
    syntax::parse_full(&t).unwrap_or_else(|e| panic!("the engine refused the c1f: {e}\n{t}"))
}
fn refused(py: &str) -> Vec<String> {
    match python_to_c1f(py, &opts()) { Ok(o) => panic!("accepted:\n{}", o.c1f), Err(d) => d.iter().map(render).collect() }
}
fn one(py: &str) -> String { let r = refused(py); assert_eq!(r.len(), 1, "{r:?}"); r.into_iter().next().unwrap() }
/// the syntax tree of an expression, as the engine reads it
fn e(t: &str) -> String { format!("{:?}", expr::parse(t).unwrap_or_else(|x| panic!("{t}: {x}"))) }
fn b(t: &str) -> String { format!("{:?}", expr::parse_block(t).unwrap_or_else(|x| panic!("{t}: {x}"))) }

// ---- getters -----------------------------------------------------------------------------------------------------------------------

#[test]
fn a_property_is_a_getter() {
    let p = pack("class A:\n    @property\n    def x(self):\n        return self.y + 1\n");
    assert_eq!((p.getters.len(), p.getters[0].cls.as_str(), p.getters[0].prop.as_str()), (1, "A", "x"));
    assert_eq!(e(&p.getters[0].parts[0].1), e("this.y + 1"));
    assert_eq!(p.getters[0].parts[0].0, None);
}

#[test]
fn if_elif_else_are_the_arms_of_a_getter() {
    let p = pack("class A:\n    @property\n    def x(self):\n        if self.k == 'a':\n            return 1\n        elif self.k == 'b':\n            return 2\n        else:\n            return 3\n");
    let g = &p.getters[0];
    assert_eq!(g.parts.len(), 3);
    assert_eq!((e(g.parts[0].0.as_ref().unwrap()), e(&g.parts[0].1)), (e("this.k == 'a'"), e("1")));
    assert_eq!((e(g.parts[1].0.as_ref().unwrap()), e(&g.parts[1].1)), (e("this.k == 'b'"), e("2")));
    assert_eq!((g.parts[2].0.clone(), e(&g.parts[2].1)), (None, e("3")));
}

#[test]
fn an_early_return_makes_the_rest_the_else_arm() {
    let p = pack("class A:\n    @property\n    def x(self):\n        if self.k == None:\n            return 0\n        return self.k + 1\n");
    let g = &p.getters[0];
    assert_eq!(g.parts.len(), 2);
    assert_eq!((g.parts[1].0.clone(), e(&g.parts[1].1)), (None, e("this.k + 1")));
}

#[test]
fn locals_before_the_value_are_a_block() {
    let p = pack("class A:\n    @property\n    def x(self):\n        n = len(self.items)\n        return n * 2\n");
    assert_eq!(b(&p.getters[0].parts[0].1), b("n = len(this.items)\nn * 2"));
}

#[test]
fn lazy_and_cached_decorate_a_property() {
    let p = pack("class A:\n    @lazy\n    @cached\n    @property\n    def x(self):\n        return 1\n    @lazy\n    @property\n    def y(self):\n        return 2\n");
    assert_eq!((p.getters[0].lazy, p.getters[0].cached, p.getters[1].lazy, p.getters[1].cached), (true, true, true, false));
}

#[test]
fn a_comment_above_a_definition_is_its_doc() {
    let p = pack("class A:\n    # what x is\n    # in two lines\n    @property\n    def x(self):\n        return 1\n");
    assert_eq!(p.getters[0].doc, "what x is\nin two lines");
}

// ---- setters -----------------------------------------------------------------------------------------------------------------------

#[test]
fn on_set_is_a_setter_and_the_underscores_of_its_name_are_hyphens() {
    let p = pack("class A:\n    @on_set('status')\n    def replan_task(self):\n        if self.status == 'done':\n            self.goal.replan = 'x'\n        elif self.status == 'stuck':\n            self.note = 'y'\n        else:\n            self.note = ''\n");
    let s = &p.setters[0];
    assert_eq!((s.cls.as_str(), s.prop.as_str(), s.name.as_str()), ("A", "status", "replan-task"));
    assert_eq!(e(&s.when), e("this.status == 'done'"));
    assert_eq!(s.writes, vec![("this.goal".to_string(), "replan".to_string(), "'x'".to_string())]);
    assert_eq!((e(&s.els[0].0), s.els[0].1.len()), (e("this.status == 'stuck'"), 1));
    assert_eq!(s.els[1].0, "True");
}

#[test]
fn a_setter_with_no_if_is_always() {
    let p = pack("class A:\n    @on_set('x')\n    def go(self):\n        self.y = 1\n        self.z += [2]\n");
    let s = &p.setters[0];
    assert_eq!(s.when, "True");
    assert_eq!(s.writes.len(), 2);
    assert_eq!(s.writes[1].1, "+=z");
}

#[test]
fn the_second_parameter_of_a_setter_is_the_value_written() {
    let p = pack("class A:\n    @on_set('report')\n    def say(self, v):\n        self.out = v['text']\n");
    assert_eq!(e(&p.setters[0].writes[0].2), e("this.report['text']"));
}

#[test]
fn on_write_on_append_on_load_and_a_key() {
    let p = pack("class A:\n    @on_write('p')\n    def w(self):\n        self.q = 1\n    @on_append('p')\n    def a(self):\n        self.q = 2\n    @on_load('p')\n    def l(self):\n        self.q = 3\n    @on_write('m', key='k')\n    def kk(self):\n        self.q = k\n");
    let f = |i: usize| (p.setters[i].on_write, p.setters[i].on_append, p.setters[i].on_load, p.setters[i].key.clone());
    assert_eq!((f(0), f(1), f(2), f(3)), ((true, false, false, String::new()), (false, true, false, String::new()), (false, false, true, String::new()), (true, false, false, "k".into())));
}

#[test]
fn for_locals_constructors_deaths_apply_and_super() {
    let p = pack("class A:\n    @on_set('fresh')\n    def open_cases(self):\n        if len(self.fresh) > 0:\n            for f in self.fresh:\n                n = f['key']\n                Case('Case:' + n, kind=f['kind'], at=clock)\n                delete(entity('Old:x'))\n            apply(self.code)\n            t = eval(self.code)\n            super()\n");
    let w = &p.setters[0].writes;
    let kinds: Vec<&str> = w.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(kinds, vec!["FOR", "LET", "('Case:' + n)", "Old:x", "END", "APPLY", "APPLY", "SUPER"]);
    assert_eq!(w[0].1, "f");
    assert_eq!(w[2].1, syntax::CTOR);
    assert_eq!(w[2].2, "Case(kind: f['kind'], at: clock)");
    assert_eq!(w[3].1, syntax::KILL);
}

// ---- entities ----------------------------------------------------------------------------------------------------------------------

#[test]
fn entity_is_a_literal_a_keyed_literal_or_a_read_by_id() {
    let p = pack("class A:\n    @property\n    def x(self):\n        return [entity('membrane::Chat:main').report, entity(f'Chat:message:{self.id}:response').text, entity('Pack:' + self.k)['text'], entity(self.t).failed]\n");
    assert_eq!(e(&p.getters[0].parts[0].1), e("[membrane::Chat:main.report, Chat:message[this.id]:response.text, ${'Pack:' + this.k}['text'], ${this.t}.failed]"));
}

#[test]
fn an_id_with_a_minus_is_a_read_by_id() {
    let p = pack("class A:\n    @on_set('x')\n    def go(self):\n        entity('Pin:tool-calls').v = 1\n");
    assert_eq!(p.setters[0].writes[0].0, "${'Pin:tool-calls'}");
}

#[test]
fn django_shaped_reads_are_instances_and_entity() {
    let p = pack("class A:\n    @property\n    def x(self):\n        return [Chat.objects.all(), Chat.objects.filter(done=True, kind='m'), Chat.objects.get('main').report, Chat.get('main').report]\n");
    assert_eq!(e(&p.getters[0].parts[0].1), e("[instances('Chat'), [_e for _e in instances('Chat') if _e.done == True and _e.kind == 'm'], Chat:main.report, Chat:main.report]"));
}

// ---- types, header, schedule -------------------------------------------------------------------------------------------------------

#[test]
fn annotations_are_props() {
    let p = pack("class A(BaseModel):\n    a: str\n    b: float\n    c: bool\n    d: dict\n    e: Any\n    f: list[str]\n    g: Ref[B]\n    h: B\n");
    let ty: Vec<String> = p.props.iter().map(|x| format!("{}.{}:{}", x.cls, x.prop, x.ty.name())).collect();
    assert_eq!(ty, vec!["A.a:text", "A.b:number", "A.c:bool", "A.d:object", "A.e:any", "A.f:list of text", "A.g:ref of B", "A.h:B"]);
}

#[test]
fn the_pack_and_imports_are_derived() {
    let p = pack("class A:\n    @property\n    def x(self):\n        return 1\n");
    assert_eq!((p.name.as_deref(), p.version.as_str(), p.imports.clone()), (Some("t"), "1", vec![("phase".to_string(), 1)]));
}

#[test]
fn module_directives_keep_their_own_header() {
    let o = Options::default();
    let r = python_to_c1f("pack('m', '2')\nrequires('boot', 1)\nresident('A')\nvirtual('B')\nexport('C')\nnamespace('n')\nmapped('D', 'f16')\n", &o).unwrap();
    let p = syntax::parse_full(&r.c1f).unwrap();
    assert_eq!((p.name.as_deref(), p.version.as_str()), (Some("m"), "2"));
    assert_eq!((p.imports.clone(), p.residents.clone(), p.virtuals.clone(), p.exports.clone(), p.ns.clone(), p.mapped.clone()),
        (vec![("boot".to_string(), 1)], vec!["A".to_string()], vec!["B".to_string()], vec!["C".to_string()], Some("n".to_string()), vec![("D".to_string(), "f16".to_string())]));
}

#[test]
fn schedules_are_decorators() {
    let p = pack("class A:\n    @every('10m')\n    @property\n    def x(self):\n        return clock\n    @offset('4s', after='self.at')\n    @on_set('p')\n    def s(self):\n        self.q = 1\n    @scheduler.scheduled_job('interval', minutes=5)\n    @on_set('p')\n    def t(self):\n        self.q = 2\n    @scheduler.scheduled_job('cron', minute='0', hour='3')\n    @on_set('p')\n    def u(self):\n        self.q = 3\n    @scheduler.scheduled_job('date', run_date='self.at')\n    @on_set('p')\n    def v(self):\n        self.q = 4\n");
    use syntax::Sched;
    assert_eq!(p.getters[0].sched, Some(Sched::Every { secs: 600.0 }));
    assert_eq!(p.setters[0].sched, Some(Sched::After { secs: 4.0, anchor: "this.at".into() }));
    assert_eq!(p.setters[1].sched, Some(Sched::Every { secs: 300.0 }));
    assert_eq!(p.setters[2].sched, Some(Sched::Cron { text: "0 3 * * *".into() }));
    assert_eq!(p.setters[3].sched, Some(Sched::After { secs: 0.0, anchor: "this.at".into() }));
}

// ---- Python habits that work -------------------------------------------------------------------------------------------------------

#[test]
fn methods_slices_is_none_isinstance_and_f_strings_work() {
    let p = pack("class A:\n    @property\n    def x(self):\n        return [self.a.lower(), self.a.strip(), self.a.startswith('x'), self.a.replace('a', 'b'), ', '.join(self.l), self.d.keys(), self.d.get('k'), self.a[:5], self.l[-3:], self.a is None, self.a is not None, isinstance(self.a, Error), isinstance(self.a, (A, B)), f'n={self.n} ok']\n");
    assert_eq!(e(&p.getters[0].parts[0].1), e("[lower(this.a), strip(this.a), startswith(this.a, 'x'), replace(this.a, 'a', 'b'), join(this.l, ', '), keys(this.d), this.d['k'], head(this.a, 5), tail(this.l, 3), this.a == None, this.a != None, this.a is Error, this.a is (A, B), 'n=' + str(this.n) + ' ok']"));
}

#[test]
fn imports_of_the_listed_libraries_are_ignored() {
    let p = pack("from pydantic import BaseModel, computed_field\nfrom typing import Any, Optional\nfrom django.db import transaction\nfrom apscheduler.schedulers.background import BackgroundScheduler\n\nclass A(BaseModel):\n    @computed_field\n    @property\n    def x(self) -> int:\n        return 1\n");
    assert_eq!(p.getters.len(), 1);
}

#[test]
fn an_unrepresentable_expression_is_carried_as_c1f_text() {
    let p = pack("class A:\n    @property\n    def x(self):\n        return c1f(\"this.a if this.b else 1\")\n");
    assert_eq!(p.getters[0].parts[0].1, "this.a if this.b else 1");
}

// ---- the printer -------------------------------------------------------------------------------------------------------------------

#[test]
fn c1f_is_shown_as_python() {
    let src = "PACK t 1\nIMPORT phase 1\nPROP A.status: text\n-- the state\nA.x getter:\n  WHEN this.status == 'a': 1\n  ELSE: ${this.target}['failed'] or {}\nA.status on-setter go-now:\n  WHEN this.status == 'done':\n    this.goal.replan = 'x'\n  ELSE:\n    Case:k = Case(kind: 'a')\n";
    let py = c1f_to_python(src).unwrap();
    let want = "pack('t', '1')\nrequires('phase', 1)\n\nclass A:\n    status: str\n\n    # the state\n    @property\n    def x(self):\n        if self.status == 'a':\n            return 1\n        else:\n            return entity(self.target)['failed'] or {}\n\n    @on_set('status')\n    def go_now(self):\n        if self.status == 'done':\n            self.goal.replan = 'x'\n        else:\n            Case(entity('Case:k'), kind='a')\n";
    assert_eq!(py, want);
}

#[test]
fn what_is_shown_comes_back_the_same() {
    let src = "PACK t 1\nPROP A.status: text\nA.x getter:\n  WHEN this.status == 'a': 1\n  ELSE: ${this.target}['failed'] or {}\nA.status on-setter go-now:\n  WHEN this.status == 'done':\n    this.goal.replan = 'x'\n  ELSE:\n    Case:k = Case(kind: 'a')\n";
    let py = c1f_to_python(src).unwrap();
    let back = python_to_c1f(&py, &Options::default()).unwrap();
    assert_eq!(syntax::parse_full(&back.c1f).unwrap().setters, syntax::parse_full(src).unwrap().setters);
}

#[test]
fn a_constructor_with_a_class_given_as_a_value_is_shown_and_comes_back() {
    let src = "PACK t 1\nA.status on-setter go:\n  WHEN True:\n    (this.go['id']) = make(this.go['cls'], this.go['props'])\n";
    let shown = cliffvm::pyc1f::show(src).unwrap();
    assert!(shown.hatched.is_empty(), "no raw line: {:?}\n{}", shown.hatched, shown.python);
    assert!(shown.python.contains("make(self.go['id'], self.go['cls'], self.go['props'])"), "{}", shown.python);
    let back = python_to_c1f(&shown.python, &Options::default()).unwrap();
    assert_eq!(syntax::parse_full(&back.c1f).unwrap().setters, syntax::parse_full(src).unwrap().setters);
}

// ---- refusals: the words -----------------------------------------------------------------------------------------------------------

#[test]
fn an_import_of_a_library_is_refused_with_what_to_use() {
    assert_eq!(one("import datetime\n"), "line 1, col 1: `import datetime`: no module datetime is loaded. The time is clock, in seconds.");
    assert_eq!(one("from time import sleep\n"), "line 1, col 1: `from time import sleep`: no module time is loaded. The time is clock, in seconds.");
    assert_eq!(one("import random\n"), "line 1, col 1: `import random`: no module random is loaded. A value that differs between runs cannot be replayed: derive it from self.eid.");
    assert_eq!(one("import os\n"), "line 1, col 1: `import os`: no module os is loaded.");
}

#[test]
fn statements_the_engine_has_no_form_for() {
    assert_eq!(one("class A:\n    @on_set('x')\n    def go(self):\n        while True:\n            self.y = 1\n"), "line 4, col 9: `while True:`: a while loop has no end the engine can replay. Use for x in <list>, or a getter that recomputes when what it reads changes.");
    assert_eq!(one("class A:\n    @property\n    def x(self):\n        try:\n            return 1\n        except Exception:\n            return 2\n"), "line 4, col 9: `try:`: a failure is a value, not an exception. A getter returns Error('why'); the failure lands in failed.");
    assert_eq!(one("class A:\n    @property\n    def x(self):\n        raise ValueError('no')\n"), "line 4, col 9: `raise ValueError('no')`: a failure is a value, not an exception. A getter returns Error('why'); the failure lands in failed.");
    assert_eq!(one("class A:\n    @on_set('x')\n    def go(self):\n        with transaction.atomic():\n            self.y = 1\n"), "line 4, col 9: `with transaction.atomic():`: a setter's writes land together or not at all. Write the body without with.");
    assert_eq!(one("class A:\n    @property\n    def x(self):\n        return len(lambda r: r)\n"), "line 4, col 20: `lambda r: r`: there are no function values. Use a comprehension [f(x) for x in xs], or sort_by(rows, 'key', False).");
    assert_eq!(one("class A:\n    @on_set('x')\n    def go(self):\n        global total\n"), "line 4, col 9: `global total`: there is no module state: state is the properties of an entity. Write self.<prop>, or read a getter.");
    assert_eq!(one("class A:\n    @property\n    async def x(self):\n        return await self.y\n"), "line 3, col 5: `async def x(self):`: nothing waits or yields. A getter recomputes when the value it reads arrives.");
}

#[test]
fn calls_of_what_the_engine_does_not_have() {
    let get = |body: &str| one(&format!("class A:\n    @property\n    def x(self):\n        return {body}\n"));
    assert_eq!(get("int(self.t)"), "line 4, col 16: `int(self.t)`: no int(). num(x) reads a number from a text.");
    assert_eq!(get("sum(self.l)"), "line 4, col 16: `sum(self.l)`: no sum(). fold(0, [acc + x for x in xs]) adds a list.");
    assert_eq!(get("range(3)"), "line 4, col 16: `range(3)`: no range(). A for statement loops over a list.");
    assert_eq!(get("print(1)"), "line 4, col 16: `print(1)`: no print(). A class has no output but its properties.");
    assert_eq!(get("lowr(self.t)"), "line 4, col 16: `lowr(self.t)`: no function lowr. Did you mean lower?");
    assert_eq!(get("zzzz(1)"), "line 4, col 16: `zzzz(1)`: no function zzzz.");
    assert_eq!(get("self.t.title()"), "line 4, col 16: `self.t.title()`: no method title(). The engine calls functions: f(x), not x.f().");
    assert_eq!(get("self.l.append(1)"), "line 4, col 16: `self.l.append(1)`: a value is never changed in place. self.items += [x] appends to a property; concat(xs, [x]) makes a new list.");
    assert_eq!(get("'{}'.format(1)"), "line 4, col 16: `'{}'.format(1)`: no format(). Join texts with +, and str(x) for a value.");
    assert_eq!(get("self.a % 2"), "line 4, col 16: `self.a % 2`: % is not an operator here. The remainder of a by b is a - Int(a / b) * b.");
    assert_eq!(get("self.a // 2"), "line 4, col 16: `self.a // 2`: // is not an operator here. Int(a / b) drops the fraction.");
    assert_eq!(get("self.a ** 2"), "line 4, col 16: `self.a ** 2`: ** is not an operator here. A power is a repeated product (a * a).");
    assert_eq!(get("self.l[1:3]"), "line 4, col 16: `self.l[1:3]`: a slice is not an expression here. head(x, n) is the first n, tail(x, n) the last n.");
    assert_eq!(get("len(self.l, key=1)"), "line 4, col 16: `len(self.l, key=1)`: arguments are positional: f(value), not f(name=value).");
}

#[test]
fn shapes_of_a_class_the_engine_has_no_form_for() {
    assert_eq!(one("class A:\n    n: int = 5\n"), "line 2, col 5: `n: int = 5`: a field has no default: it is set by a write. A getter gives a fixed value: @property, return it.");
    assert_eq!(one("class A(Thing):\n    pass\n"), "line 1, col 9: `Thing`: a class has no base but Phase, BaseModel or Entity.");
    assert_eq!(one("class A:\n    def x(self):\n        return 1\n"), "line 2, col 5: `def x(self):`: a method needs a decorator: @property for a getter, @on_set('prop') for a setter.");
    assert_eq!(one("class A:\n    @cache\n    @property\n    def x(self):\n        return 1\n"), "line 2, col 5: `@cache`: no decorator @cache. The decorators are @property, @lazy, @cached, @on_set('prop'), @on_write('prop'), @on_append('prop'), @on_load('prop'), @every('10m'), @offset('4s', after='expr').");
    assert_eq!(one("class A:\n    @field_validator('x')\n    def v(self):\n        self.y = 1\n"), "line 2, col 5: `@field_validator('x')`: @field_validator checks before a write and returns the value; a setter reacts after the write. Use @on_set('prop').");
    assert_eq!(one("class A:\n    @property\n    def x(self, k):\n        return 1\n"), "line 3, col 17: `k`: a getter takes self only.");
    assert_eq!(one("class A:\n    @on_set('x')\n    def go(self):\n        return 1\n"), "line 4, col 9: `return 1`: a setter writes; it returns nothing. Write self.<prop> = <value>.");
    assert_eq!(one("class A:\n    @property\n    def x(self):\n        self.y = 1\n        return 1\n"), "line 4, col 9: `self.y = 1`: a getter reads; a write belongs in a setter (@on_set('prop')).");
    assert_eq!(one("class A:\n    @property\n    def x(self):\n        if self.a:\n            if self.b:\n                return 1\n            return 2\n        return 3\n"), "line 5, col 13: `if self.b:`: an arm of a getter is one expression. Write the inner if as a if c else b.");
    assert_eq!(one("class A:\n    @on_set('x')\n    def go(self):\n        for i in self.l:\n            if i:\n                self.y = i\n"), "line 5, col 13: `if i:`: a for body holds writes only. Filter the list: for x in [x for x in xs if c].");
    assert_eq!(one("class A:\n    @on_set('x')\n    def go(self):\n        if self.a:\n            self.y = 1\n        self.z = 2\n"), "line 6, col 9: `self.z = 2`: an if/else ends a setter. Move what follows into each branch.");
    assert_eq!(one("class A:\n    x: Foo[int]\n"), "line 2, col 8: `Foo[int]`: no type Foo[int]. The types are str, float, bool, dict, Any, list[T], Ref[T], or a class name.");
}

#[test]
fn shapes_of_an_expression_the_engine_has_no_form_for() {
    let get = |body: &str| one(&format!("class A:\n    @property\n    def x(self):\n        return {body}\n"));
    assert_eq!(get("{1: 2}"), "line 4, col 17: `1`: a dict key is a text literal: {'name': v}.");
    assert_eq!(get("[a for a in self.l for b in a]"), "line 4, col 16: `[a for a in self.l for b in a]`: a comprehension has one for.");
    assert_eq!(get("(a for a in self.l)"), "line 4, col 16: `(a for a in self.l)`: a generator is not a value. Write [ ... ] for a list.");
    assert_eq!(get("{1, 2}"), "line 4, col 16: `{1, 2}`: no set. A list [a, b]; distinct(xs) drops the repeats.");
    assert_eq!(get("(y := 1)"), "line 4, col 17: `y := 1`: no := here. Write a local on its own line.");
}

#[test]
fn the_wrong_python_a_model_writes_gets_a_reason_at_its_place() {
    // JavaScript shapes: the class header and the methods
    assert_eq!(one("class ChatReply extends Phase {\n  get unanswered() { return 1; }\n}\n"), "line 1, col 17: `extends`: not valid Python: expected ':' or '(', found the name extends.");
    assert_eq!(one("class A:\n    get x() {\n        return 1\n    }\n"), "line 2, col 9: `x`: not valid Python: expected end of line, found the name x.");
    assert_eq!(one("class A:\n    def x(self) {\n        return 1\n    }\n"), "line 2, col 17: `{`: not valid Python: expected ':', found '{'.");
    assert_eq!(one("class A:\n    @property\n    def x(self):\n        return 1;\n        let y = 2;\n"), "line 5, col 13: `y`: not valid Python: expected end of line, found the name y.");
}

#[test]
fn every_refusal_of_a_text_is_reported_not_only_the_first() {
    let r = refused("import os\nclass A:\n    @property\n    def x(self):\n        return int(1)\n");
    assert_eq!(r.len(), 2, "{r:?}");
}

// ---- the engine's own refusal, back at the model's line -----------------------------------------------------------------------------

#[test]
fn an_engine_refusal_names_the_line_of_the_python() {
    let py = "class A:\n    @property\n    def x(self):\n        return self.y\n\n    @property\n    def z(self):\n        return self.x +\n";
    let r = python_to_c1f(py, &opts());
    // the transpiler refuses the half expression itself; an engine refusal of a text it accepted is mapped by the line map
    assert!(r.is_err());
    let o = python_to_c1f("class A:\n    @property\n    def x(self):\n        return self.y\n\n    @property\n    def z(self):\n        return self.x\n", &opts()).unwrap();
    let c_line = o.c1f.lines().position(|l| l.starts_with("A.z getter")).unwrap() + 1;
    assert_eq!(o.lines[c_line - 1], 8);
    assert_eq!(engine_error(&format!("getter A.z: line {c_line}: boom"), &o.lines), "getter A.z: line 8: boom");
}

// ---- a name nothing defines ---------------------------------------------------------------------------------------------------------

fn with_known(py: &str, known: &[&str]) -> Result<String, Vec<String>> {
    let o = Options { known: Some(known.iter().map(|s| s.to_string()).collect()), ..opts() };
    python_to_c1f(py, &o).map(|o| o.c1f).map_err(|d| d.iter().map(render).collect())
}

/// the live text of 12-28 (Haiku on Memo): `chat_ref` is defined nowhere, `chat` returns an id text
const CHAT_REF: &str = "class ChatMessageAnswer(Phase):\n    @property\n    def chat(self):\n        return 'membrane::Chat:main'\n\n    @property\n    def situations(self):\n        return [m for m in self.chat_ref.unanswered]\n";

#[test]
fn a_name_nothing_defines_is_refused_with_the_nearest_name() {
    let r = with_known(CHAT_REF, &["args", "state"]).unwrap_err();
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0], "line 8, col 28: `self.chat_ref`: no property chat_ref: nothing in this class or its bases defines it. Did you mean chat?");
}

#[test]
fn a_name_the_class_or_its_bases_or_the_vm_defines_is_accepted() {
    let py = "class A(Phase):\n    reply: str\n\n    @property\n    def x(self):\n        return [self.reply, self.args, self.eid, self.updated, self.y]\n\n    @on_set('situations')\n    def run(self):\n        self.reply = self.x\n";
    let c = with_known(py, &["args", "y"]).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(c.contains("A.x getter"), "{c}");
    // the property a trigger names is a name of the class too; a name written to that nothing defines is refused
    assert!(with_known("class A(Phase):\n    @on_set('situations')\n    def run(self):\n        self.situations = self.situations\n", &["args"]).is_ok());
    assert!(with_known("class A(Phase):\n    @on_set('situations')\n    def run(self):\n        self.out = 1\n", &["args"]).is_err());
}

#[test]
fn without_known_a_name_is_not_checked() {
    assert!(python_to_c1f(CHAT_REF, &opts()).is_ok(), "no known names given: nothing to check them against");
    assert!(python_to_c1f("class A:\n    @property\n    def x(self):\n        return self.nowhere\n", &opts()).is_ok());
}

#[test]
fn a_property_that_is_an_id_text_is_not_an_entity() {
    let py = "class A(Phase):\n    @property\n    def chat(self):\n        return 'membrane::Chat:main'\n\n    @property\n    def n(self):\n        return len(self.chat.unanswered)\n";
    let r = refused(py);
    assert_eq!(r, vec!["line 8, col 20: `self.chat`: self.chat is a text, not an entity. entity(self.chat).unanswered is the entity's property.".to_string()]);
    // a WRITE to it is the c1f form `(this.chat).report = v`: the target text names the entity (the shipped mentions pack writes `(this.ask_fetch).send`)
    let w = "class A(Phase):\n    @property\n    def chat(self):\n        return 'membrane::Chat:main'\n\n    @on_set('situations')\n    def run(self):\n        self.chat.report = {'text': 'x'}\n";
    assert!(python_to_c1f(w, &opts()).is_ok());
    // the entity read of the text is the form that works; a text that is no id is nobody's mistake
    let ok = "class A(Phase):\n    @property\n    def chat(self):\n        return 'membrane::Chat:main'\n\n    @property\n    def n(self):\n        return len(entity(self.chat).unanswered)\n";
    assert!(python_to_c1f(ok, &opts()).is_ok());
    let plain = "class A(Phase):\n    @property\n    def t(self):\n        return 'hello there'\n\n    @property\n    def n(self):\n        return len(self.t.words)\n";
    assert!(python_to_c1f(plain, &opts()).is_ok());
}

#[test]
fn py_to_c1f_takes_the_known_names_as_a_second_argument() {
    let v = ev("[str(why(r)) for r in [py_to_c1f('class A(Phase):\\n    @property\\n    def x(self):\\n        return self.chat_ref\\n', ['args'])]][0]").unwrap();
    assert!(v.as_str().unwrap().contains("no property chat_ref"), "{v}");
    let v = ev("py_to_c1f('class A(Phase):\\n    @property\\n    def x(self):\\n        return self.args\\n', ['args'])").unwrap();
    assert!(v.as_str().unwrap().contains("A.x getter"), "{v}");
}

// ---- the builtins ------------------------------------------------------------------------------------------------------------------

fn ev(src: &str) -> Result<serde_json::Value, String> { cliffvm::evaluate_json(src, "{}").map(|s| serde_json::from_str(&s).unwrap()) }

#[test]
fn py_to_c1f_and_c1f_to_py_are_builtins() {
    assert!(expr::RESERVED.contains(&"py_to_c1f") && expr::RESERVED.contains(&"c1f_to_py"));
    let v = ev("py_to_c1f('class A:\\n    @property\\n    def x(self):\\n        return 1\\n')").unwrap();
    assert!(v.as_str().unwrap().contains("A.x getter"), "{v}");
    let v = ev("c1f_to_py('A.x getter: 1\\n')").unwrap();
    assert!(v.as_str().unwrap().contains("def x(self):"), "{v}");
    let e = ev("[str(why(r)) for r in [py_to_c1f('import os\\n')]][0]").unwrap();
    assert!(e.as_str().unwrap().contains("line 1, col 1: `import os`: no module os is loaded."), "{e}");
}

#[test]
fn py_error_gives_an_engine_refusal_the_line_of_the_python() {
    assert!(expr::RESERVED.contains(&"py_error"));
    // the second annotation is line 3 of the Python; the seat wrote 5 lines (PACK and IMPORTs) before the c1f, whose second line is the engine's line 7
    let v = ev("py_error('class Bad(Phase):\\n    reply: str\\n    reply: str\\n', 'pack bad: line 7: PROP Bad.reply is declared twice', 5)").unwrap();
    assert_eq!(v.as_str().unwrap(), "pack bad: line 3: PROP Bad.reply is declared twice");
    // a line the seat wrote itself stays as the engine said it
    let v = ev("py_error('class Bad(Phase):\\n    reply: str\\n', 'pack bad: line 2: unknown pack', 5)").unwrap();
    assert_eq!(v.as_str().unwrap(), "pack bad: line 2: unknown pack");
}

#[test]
fn a_refusal_of_py_to_c1f_is_an_error_value_a_getter_can_read() {
    // the seat reads the refusal inside a comprehension, so it is a value and no failure of the entity
    let v = ev("[(str(why(r)) if r is Error else r) for r in [py_to_c1f('import os\\n')]][0]").unwrap();
    assert!(v.as_str().unwrap().contains("line 1, col 1: `import os`: no module os is loaded."), "{v}");
    let v = ev("[(str(why(r)) if r is Error else r) for r in [py_to_c1f('class A:\\n    x: str\\n\\n    @property\\n    def y(self):\\n        return self.x\\n')]][0]").unwrap();
    assert!(v.as_str().unwrap().contains("A.x"), "an accepted text is the c1f: {v}");
}

// ---- a bare name nothing defines ----------------------------------------------------------------------------------------------------

/// the live text of 12-28 14:55 (Haiku on Memo): `channel` is defined nowhere; the class loaded and did nothing
const CHANNEL: &str = "class AnswerUnansweredChat(Phase):\n    @property\n    def chat(self):\n        return 'membrane::Chat:main'\n\n    @property\n    def situations(self):\n        return [m for m in channel.chat.unanswered if m.via in ('api', 'chat')]\n\n    @on_set('situations')\n    def run(self, situation):\n        channel.chat.report = {'text': 'Yes, I am here.', 'since': situation.at}\n";

#[test]
fn a_bare_name_nothing_defines_is_refused() {
    let r = with_known(CHANNEL, &["args", "state"]).unwrap_err();
    assert!(r.iter().any(|d| d == "line 8, col 28: `channel`: no name channel: a name is a local, a parameter or a loop variable; the class's own properties are self.<name>; entity('<id>') reads any other entity."), "{r:?}");
    assert!(r.iter().any(|d| d.starts_with("line 12, col 9: `channel`: no name channel:")), "{r:?}");
}

#[test]
fn a_bare_name_the_code_defines_is_accepted() {
    let py = "class A(Phase):\n    reply: str\n\n    @property\n    def xs(self):\n        return [len(y) for y in ['a', 'b']]\n\n    @on_set('reply')\n    def run(self, v):\n        t = v\n        self.reply = t + str(len(self.xs)) + str(clock)\n";
    with_known(py, &["args"]).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn a_bare_name_is_not_checked_without_the_known_names() {
    python_to_c1f(CHANNEL, &opts()).unwrap();
}

#[test]
fn a_bare_name_near_a_property_offers_it() {
    let r = with_known("class A(Phase):\n    @property\n    def chat(self):\n        return 1\n\n    @property\n    def x(self):\n        return chats\n", &["args"]).unwrap_err();
    assert_eq!(r[0], "line 8, col 16: `chats`: no name chats: a name is a local, a parameter or a loop variable; the class's own properties are self.<name>; entity('<id>') reads any other entity. Did you mean self.chat?");
}

const IDS: &[&str] = &["membrane::Chat:main", "Box:1"];
fn ids_opts<'a>(ids: &'a [&str]) -> Options<'a> {
    // a leaked closure per test is fine: the tests are short
    let f: &'a dyn Fn(&str) -> bool = Box::leak(Box::new({ let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect(); move |id: &str| ids.iter().any(|i| i == id) }));
    Options { exists: Some(cliffvm::pyc1f::Exists(f)), ..opts() }
}

// ---- a property written inside an id ------------------------------------------------------------------------------------------------

/// the live text of 12-28 15:44 (Haiku on Memo): the property is written inside the id; the class loaded and read an entity that does not exist
#[test]
fn a_property_written_inside_an_entity_id_is_refused_with_the_rewrite() {
    let r = python_to_c1f("class A(Phase):\n    @property\n    def situations(self):\n        return entity('membrane::Chat:main.unanswered')\n", &ids_opts(IDS)).unwrap_err();
    let r: Vec<String> = r.iter().map(render).collect();
    assert_eq!(r, vec!["line 4, col 16: `entity('membrane::Chat:main.unanswered')`: the property is not part of the id. entity('membrane::Chat:main').unanswered reads it, entity('membrane::Chat:main').unanswered = <value> writes it.".to_string()]);
}

#[test]
fn a_second_argument_to_entity_is_refused_with_the_assignment() {
    let r = python_to_c1f("class A(Phase):\n    @property\n    def x(self):\n        return entity('membrane::Chat:main.report', 1)\n", &ids_opts(IDS)).unwrap_err();
    let r: Vec<String> = r.iter().map(render).collect();
    assert_eq!(r, vec!["line 4, col 16: `entity('membrane::Chat:main.report', 1)`: entity() takes one id; a property is written by assignment: entity('membrane::Chat:main').report = <value>.".to_string()]);
    let r = python_to_c1f("class A(Phase):\n    @property\n    def x(self):\n        return entity('Box:1', 1)\n", &ids_opts(IDS)).unwrap_err();
    let r: Vec<String> = r.iter().map(render).collect();
    assert_eq!(r, vec!["line 4, col 16: `entity('Box:1', 1)`: entity() takes one id; a property is written by assignment: entity('Box:1').<prop> = <value>.".to_string()]);
}

#[test]
fn an_id_as_the_argument_of_a_setter_decorator_is_refused() {
    let r = python_to_c1f("class A(Phase):\n    @on_set('membrane::Chat:main.unanswered')\n    def run(self, v):\n        self.x = v\n", &ids_opts(IDS)).unwrap_err();
    let r: Vec<String> = r.iter().map(render).collect();
    assert_eq!(r, vec!["line 2, col 5: `@on_set('membrane::Chat:main.unanswered')`: @on_set names a property of this class, as in @on_set('situations'); an id is read in the body with entity('<id>').".to_string()]);
}

/// nothing certain is refused: a plain id, a keyed id, an id whose tail is not a name, an entity whose key has a dot (`Setting:chat.name` is one in the shipped packs), and every id when the host says nothing about ids
#[test]
fn ids_that_are_ids_are_not_refused() {
    let with = |py: &str| python_to_c1f(py, &ids_opts(&["Setting:chat", "Setting:chat.name", "Box:1"])).unwrap_or_else(|d| panic!("{:?}", d.iter().map(render).collect::<Vec<_>>()));
    with("class A(Phase):\n    @property\n    def x(self):\n        return entity('Setting:chat.name').current\n");
    python_to_c1f("class A(Phase):\n    @property\n    def x(self):\n        return entity('membrane::Chat:main.unanswered')\n", &opts()).unwrap();
    c1f("class A(Phase):\n    @property\n    def x(self):\n        return entity('membrane::Chat:main').unanswered\n");
    c1f("class A(Phase):\n    @property\n    def x(self):\n        return entity('Identifier:name:abc')\n");
    c1f("class A(Phase):\n    @property\n    def x(self):\n        return entity('Box:1.5')\n");
}

// ---- a field nothing reads, an id that cannot exist -----------------------------------------------------------------------------

fn host(py: &str, ids: &'static [&'static str], classes: &'static [&'static str]) -> Result<cliffvm::pyc1f::Out, Vec<String>> {
    let ex = move |id: &str| ids.contains(&id);
    let cl = move |c: &str| classes.contains(&c);
    let o = Options { known: Some(vec!["args".into(), "state".into()]), exists: Some(cliffvm::pyc1f::Exists(&ex)), class_exists: Some(cliffvm::pyc1f::ClassExists(&cl)), ..opts() };
    python_to_c1f(py, &o).map_err(|d| d.iter().map(cliffvm::pyc1f::render).collect())
}

/// live (Memo, 12-28 18:02): the model's class declares the field it is to fill in and nothing reads it
const UNREAD: &str = "class ChatAnswerFinal(Phase):\n    @property\n    def situations(self):\n        return [m for m in entity('membrane::Chat:main').unanswered]\n\n    # the model fills this in: the reply text for the chat report\n    text: str\n";

#[test]
fn a_field_nothing_reads_is_refused_with_the_rewrite_from_the_text() {
    let r = host(UNREAD, &["membrane::Chat:main"], &["Chat"]).unwrap_err();
    assert_eq!(r, vec!["line 7, col 5: `text: str`: field text is never read: an @on_set('text') acts on what the model fills in, e.g. entity('membrane::Chat:main').<prop> = self.text".to_string()]);
}

#[test]
fn a_field_a_setter_acts_on_is_accepted() {
    let py = "class A(Phase):\n    @property\n    def situations(self):\n        return [m for m in entity('membrane::Chat:main').unanswered]\n\n    text: str\n\n    @on_set('text')\n    def go(self, v):\n        entity('membrane::Chat:main').report = {'text': self.text, 'since': 1}\n";
    host(py, &["membrane::Chat:main"], &["Chat"]).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn a_field_a_getter_reads_is_accepted() {
    let py = "class A(Phase):\n    text: str\n\n    @property\n    def shown(self):\n        return self.text\n";
    host(py, &[], &[]).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn a_field_nothing_reads_is_not_checked_without_the_host() {
    python_to_c1f(UNREAD, &opts()).unwrap();
}

#[test]
fn a_field_nothing_reads_without_an_id_in_the_class_has_no_example() {
    let r = host("class A(Phase):\n    text: str\n", &[], &[]).unwrap_err();
    assert_eq!(r, vec!["line 2, col 5: `text: str`: field text is never read: an @on_set('text') acts on what the model fills in".to_string()]);
}

/// live (Memo, 12-28 18:02): the id is no id at all
const NOID: &str = "class AnswerChat(Phase):\n    @property\n    def situations(self):\n        return [m for m in entity('Chat_main').unanswered]\n\n    @property\n    def sent(self):\n        return entity('membrane::Chat:main').report\n";

#[test]
fn an_entity_text_that_is_no_id_is_refused() {
    let r = host(NOID, &["membrane::Chat:main"], &["Chat"]).unwrap_err();
    assert!(r.iter().any(|d| d == "line 4, col 28: `entity('Chat_main')`: no such entity: an id is Class:key or ns::Class:key. Did you mean entity('membrane::Chat:main')?"), "{r:?}");
}

#[test]
fn an_entity_text_that_is_no_id_and_has_no_near_one_has_no_suggestion() {
    let r = host(&NOID.replace("Chat_main", "Zed_zed"), &["membrane::Chat:main"], &["Chat"]).unwrap_err();
    assert!(r.iter().any(|d| d == "line 4, col 28: `entity('Zed_zed')`: no such entity: an id is Class:key or ns::Class:key."), "{r:?}");
}

#[test]
fn an_id_of_a_class_that_does_not_exist_is_refused() {
    let py = "class A(Phase):\n    @property\n    def x(self):\n        return entity('Nope:1').n\n";
    let r = host(py, &[], &["Chat"]).unwrap_err();
    assert!(r.iter().any(|d| d == "line 4, col 16: `entity('Nope:1')`: no such class Nope: no entity of it exists or can be born."), "{r:?}");
}

#[test]
fn an_id_of_a_class_the_text_defines_or_a_namespace_or_an_entity_not_yet_born_is_accepted() {
    let py = "class A(Phase):\n    @property\n    def x(self):\n        return [entity('A:next').n, entity('Chat:later').n, entity('os::Process:1').n]\n";
    host(py, &[], &["Chat"]).unwrap_or_else(|e| panic!("{e:?}"));
}
