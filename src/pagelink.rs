//! The page's link, native (#1143, docs/graph-link.md; operator 2026-11-28: a page is a peer like any other, and nothing of the link is an entity or a property the model could see). `POST /ui/link` is a long poll:
//! the page's engine posts a frame, and the answer is held until something is due. This driver holds the `Request` the door made for it (the route family `link` of packs/link_route.c1f only CLAIMS the route),
//! keeps what the page and the seat have told each other in Rust, and talks to the ENGINE through the host's API alone: what the seat reads of the page (`Host::link_keys`), the page's values (`Host::feed_val`),
//! the seat's writes to the page (`Host::take_forwarded`), a refused write (`Host::refuse`), and whether a link is up (`Host::set_linked`).
//!   FRAME (page -> seat)  {v: 1, ns, n, ack, hidden, epoch, resync?, subs: [[eid, prop]], unsubs: [[eid, prop]], vals: [{id, prop, value} | {id, gone: true} | {id, refused}], res: [{wid, ok: true} | {wid, refused}]}
//!   REPLY (seat -> page)  {v: 1, epoch, n, resync?, reset?, vals: [{id, prop, value} | {id, refused}], want: [{eid, props}] | null, wr: [{wid, id, prop, value}]}
//! `vals` of a reply are the seat's own values the page subscribed to (policy: `LinkAllow:*` prefixes, never `Chat:`; caps: `link_max_*`); `want` is what the seat reads of the page and `wr` what it writes to it. The numbers
//! (hold, lease, window, caps) are the facts of the Boot entity (`Boot.lk_*`, packs/link.c1f). State, not events: many changes between two polls are ONE value, the last; a lost reply is sent again (nothing was acked).
use crate::fields::LinkVal;
use crate::host::Host;
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

const WRITER: &str = "link:page";

struct Sub {
    /// the id as the page spells it (`membrane::Setting:x`), the id as the seat keeps it (`Setting:x`), the property
    wid: String, sid: String, prop: String,
    live: bool, capped: bool,
    ver: u64, last: Option<J>,
    sent_n: Option<u64>, sent_sig: Option<String>, ackd: Option<String>,
}
struct Held { req: String, at: Instant, now: bool, reset: bool }
struct Wr { wid: String, id: String, prop: String, value: J, by: String, sent_n: Option<u64> }
struct Page {
    last_n: u64, ack: u64, out_n: u64, hidden: bool, heard: Instant,
    held: Option<Held>,
    subs: Vec<Sub>,
    want_sent: Option<J>, want_n: u64,
    wr: Vec<Wr>,
}

pub struct PageLinks { pages: BTreeMap<String, Page>, handled: HashSet<String>, epoch: String, next_wid: u64 }

fn num(h: &Host, prop: &str, default: f64) -> f64 { h.get("Boot:seat", prop).as_f64().unwrap_or(default) }
fn text_len(v: &J) -> usize { match v { J::Null => 0, J::String(s) => s.chars().count(), other => other.to_string().chars().count() } }

impl PageLinks {
    pub fn new(h: &Host) -> PageLinks { PageLinks { pages: BTreeMap::new(), handled: HashSet::new(), epoch: format!("{}", h.now()), next_wid: 1 } }

    /// One turn: take the frames that arrived, answer the polls that are due, let the pages that went silent go.
    pub fn pump(&mut self, h: &Host) {
        let mut present: HashSet<String> = HashSet::new();
        for req in h.eids_with_prefix("Request:") {
            present.insert(req.clone());
            if self.handled.contains(&req) { continue }
            let route = h.get(&req, "route");
            let Some(route) = route.as_str() else { continue };   // not known yet: look again next turn
            if route != "/ui/link" { self.handled.insert(req); continue }
            if h.get(&req, "method").as_str() != Some("POST") || h.get(&req, "entrant") != J::Bool(true) { self.handled.insert(req); continue }   // the door answers these (405, 401)
            self.handled.insert(req.clone());
            self.frame(h, &req);
        }
        self.handled.retain(|r| present.contains(r));
        let names: Vec<String> = self.pages.keys().cloned().collect();
        for ns in &names { self.carry(h, ns); }
        for ns in &names { self.answer(h, ns); }
        for ns in &names { self.lease(h, ns); }
    }

    fn respond(&self, h: &Host, req: &str, status: u16, body: J) {
        let mut head = json!({"status": status, "body": body});
        if status == 200 { head["headers"] = json!({"cache-control": "no-store"}); }
        h.write(req, "respond", head, WRITER);
    }
    fn err(&self, h: &Host, req: &str, status: u16, msg: &str) { self.respond(h, req, status, json!({"error": {"message": msg, "type": "membrane_error"}})); }

    /// A frame: checked, stamped, its answers (`res`, `vals`) taken, its subscriptions taken or refused; the poll it is stays held until `answer` says it is due.
    fn frame(&mut self, h: &Host, req: &str) {
        let maxf = num(h, "lk_max_frame", 262144.0) as usize;
        let body = h.get(req, "body");
        let text = body.as_str().unwrap_or("");
        if text.chars().count() > maxf { return self.err(h, req, 413, &format!("a frame is at most {maxf} characters")); }
        let f: J = serde_json::from_str(text).unwrap_or(J::Null);
        let ns = f["ns"].as_str().unwrap_or("").to_string();
        let ns_ok = ns.len() == 9 && ns.starts_with('p') && ns == ns.to_lowercase() && !ns.chars().any(|c| "_#./:-~ ".contains(c));
        let n = f["n"].as_u64().unwrap_or(0);
        if !(ns_ok && f["n"].is_u64() && n >= 1) { return self.err(h, req, 400, "a frame needs ns (the page name the seat gave) and n (the page's frame counter, from 1)"); }
        let epoch = self.epoch.clone();
        let reply = |this: &Self, h: &Host, v: J| this.respond(h, req, 200, v);
        if let Some(p) = self.pages.get(&ns) {
            if n <= p.last_n { return reply(self, h, json!({"v": 1, "dup": true, "epoch": epoch, "n": p.out_n, "vals": []})); }
        } else if self.pages.len() >= num(h, "lk_max_links", 16.0) as usize {
            let most = num(h, "lk_max_links", 16.0) as usize;
            return reply(self, h, json!({"v": 1, "refused": format!("too many links (the most is {most} per seat)"), "epoch": epoch, "n": 0, "vals": []}));
        }
        let hidden = f["hidden"] == J::Bool(true);
        let ack = if f["ack"].is_u64() && (f["epoch"].as_str().unwrap_or("").is_empty() || f["epoch"].as_str() == Some(epoch.as_str())) { f["ack"].as_u64().unwrap_or(0) } else { 0 };
        let first = !self.pages.contains_key(&ns);
        let was_hidden = self.pages.get(&ns).map_or(false, |p| p.hidden);
        let pairs = |key: &str| -> Vec<(String, String)> {
            f[key].as_array().into_iter().flatten().filter_map(|x| { let a = x.as_array()?; if a.len() != 2 { return None } let (e, p) = (a[0].as_str()?, a[1].as_str()?); if e.is_empty() || p.is_empty() { None } else { Some((e.to_string(), p.to_string())) } }).collect()
        };
        let (subs, unsubs) = (pairs("subs"), pairs("unsubs"));
        let unknown = first && n != 1;
        let quick = !subs.is_empty() || !unsubs.is_empty() || hidden != was_hidden || first || f["resync"] == J::Bool(true) || f["res"].as_array().map_or(false, |a| !a.is_empty()) || f["vals"].as_array().map_or(false, |a| !a.is_empty());
        if first {
            self.pages.insert(ns.clone(), Page { last_n: 0, ack: 0, out_n: 0, hidden: false, heard: Instant::now(), held: None, subs: vec![], want_sent: None, want_n: 0, wr: vec![] });
            h.set_linked(&ns, true);
            let vm = format!("Vm:{ns}");
            if !h.exists(&vm) { h.born(&vm, "Vm", Map::new(), WRITER); }
            if h.get(&vm, "connected_at").is_null() { h.write(&vm, "connected_at", json!(h.now()), WRITER); }
            h.write(&vm, "talk", json!("up"), WRITER);
        }
        // a poll still held for this page is released: the newer frame is the one that waits now
        let old = self.pages.get_mut(&ns).and_then(|p| p.held.take());
        if let Some(o) = old { let out_n = self.pages[&ns].out_n; self.respond(h, &o.req, 200, json!({"v": 1, "superseded": true, "epoch": epoch, "n": out_n, "vals": []})); }
        let vm = format!("Vm:{ns}");
        if hidden != was_hidden || first { h.write(&vm, "page_hidden", json!(hidden), WRITER); }
        let maxs = num(h, "lk_max_subs", 200.0) as usize;
        let maxv = num(h, "lk_max_value", 65536.0) as usize;
        let page = self.pages.get_mut(&ns).unwrap();
        page.last_n = n; page.ack = ack; page.hidden = hidden; page.heard = Instant::now();
        for s in page.subs.iter_mut() { if s.sent_n.map_or(false, |m| m <= ack) { s.ackd = s.sent_sig.clone(); } }
        for (e, p) in &unsubs { if let Some(s) = page.subs.iter_mut().find(|s| &s.wid == e && &s.prop == p) { s.live = false; } }
        for (e, p) in subs {
            if page.subs.iter().any(|s| s.wid == e && s.prop == p && s.live) { continue }
            let room = maxs.saturating_sub(page.subs.iter().filter(|s| s.live && !s.capped).count());
            let capped = room == 0;
            let sid = e.strip_prefix("membrane::").unwrap_or(&e).to_string();
            let s = Sub { wid: e.clone(), sid, prop: p.clone(), live: true, capped, ver: 0, last: None, sent_n: None, sent_sig: None, ackd: None };
            match page.subs.iter().position(|x| x.wid == e && x.prop == p) { Some(i) => page.subs[i] = s, None => page.subs.push(s) }
        }
        // what the page answered: the seat's writes it took (`res`), and its own values the seat reads (`vals`)
        for r in f["res"].as_array().into_iter().flatten() {
            let Some(wid) = r["wid"].as_str() else { continue };
            if let Some(i) = page.wr.iter().position(|w| w.wid == wid) {
                let w = page.wr.remove(i);
                if r["ok"] != J::Bool(true) {
                    let why = r["refused"].as_str().unwrap_or("refused").to_string();
                    h.refuse(&w.by, if why.starts_with("refused") { why } else { format!("refused: {why}") });
                } else { h.answered(&w.by); }
            }
        }
        let mut order: Vec<String> = vec![];
        let mut by: HashMap<String, (Map<String, J>, Option<LinkVal>)> = HashMap::new();
        for r in f["vals"].as_array().into_iter().flatten() {
            let Some(id) = r["id"].as_str() else { continue };
            let eid = format!("{ns}::{id}");
            let e = by.entry(eid.clone()).or_insert_with(|| { order.push(eid.clone()); (Map::new(), None) });
            if let Some(why) = r["refused"].as_str() { e.1 = Some(LinkVal::Refused(why.to_string())); }
            else if r["gone"] == J::Bool(true) { e.1 = Some(LinkVal::Gone); }
            else if let Some(p) = r["prop"].as_str() {
                if text_len(&r["value"]) > maxv { e.1 = Some(LinkVal::Refused("refused: too large".into())); } else { e.0.insert(p.to_string(), r["value"].clone()); e.1 = None; }
            }
        }
        for eid in order { let (props, other) = by.remove(&eid).unwrap(); h.feed_val(&eid, other.unwrap_or(LinkVal::Props(props)), n as f64); }
        self.pages.get_mut(&ns).unwrap().held = Some(Held { req: req.to_string(), at: Instant::now(), now: quick, reset: unknown });
    }

    /// What the seat has for a page: its own values it subscribed to (re-read, so a change is one more version), the writes the engine kept for it.
    fn carry(&mut self, h: &Host, ns: &str) {
        let mine = |x: &str| x == ns;
        for (id, prop, value, by) in h.take_forwarded(&mine) {
            let wid = self.next_wid.to_string(); self.next_wid += 1;
            let rest = id.split_once("::").map_or(id.clone(), |x| x.1.to_string());
            if let Some(p) = self.pages.get_mut(ns) { p.wr.push(Wr { wid, id: rest, prop, value, by, sent_n: None }); }
        }
        let allow = Self::allow(h);
        let (maxs, maxv) = (num(h, "lk_max_subs", 200.0) as usize, num(h, "lk_max_value", 65536.0) as usize);
        let Some(page) = self.pages.get_mut(ns) else { return };
        for s in page.subs.iter_mut().filter(|s| s.live) {
            let (_, why) = Self::value(h, s, &allow, maxs, maxv);
            let v = if why.is_none() { Some(Self::read(h, &s.sid, &s.prop)) } else { None };
            if v != s.last { s.ver += 1; s.last = v; }
        }
    }

    fn allow(h: &Host) -> Vec<String> {
        let mut out = vec![];
        for a in h.eids_with_prefix("LinkAllow:") { if let J::Array(ps) = h.get(&a, "prefixes") { for p in ps { if let Some(p) = p.as_str() { if !p.is_empty() { out.push(p.to_string()); } } } } }
        out
    }
    /// the verdict on a subscription: None when its value may go, else the reason (in the words the page shows)
    fn value(h: &Host, s: &Sub, allow: &[String], maxs: usize, maxv: usize) -> (Option<J>, Option<String>) {
        let veto = if s.wid.contains("::") && !s.wid.starts_with("membrane::") { Some(format!("refused: only the seat own entities can be subscribed, not {}", s.wid)) }
            else if s.sid.contains("::") { Some(format!("refused: only the seat own entities can be subscribed, not {}", s.wid)) }
            else if s.sid.starts_with("Chat:") || s.sid == "Chat" { Some("refused: chat is never sent to a page (the chat page asks the chat route; it subscribes only the doorbell)".to_string()) }
            else if !allow.iter().any(|p| s.sid.starts_with(p.as_str())) { Some(format!("refused: not replicated ({} is not under a prefix of the allow-list, LinkAllow:*)", s.sid)) }
            else if s.capped { Some(format!("refused: too many subscriptions (the most is {maxs} per link)")) }
            else { None };
        if veto.is_some() { return (None, veto); }
        let v = Self::read(h, &s.sid, &s.prop);
        let size = text_len(&v);
        if size > maxv { return (None, Some(format!("refused: too large ({size} characters, the most is {maxv})"))); }
        (Some(v), None)
    }
    /// the entity the page names, as the seat keeps it: a chat or a view is stored UNDER `membrane::`, and the two spellings are two entities: the prefixed twin is read when only it exists
    fn read(h: &Host, sid: &str, prop: &str) -> J {
        let pre = format!("membrane::{sid}");
        if h.exists(&pre) && !h.exists(sid) { h.get(&pre, prop) } else { h.get(sid, prop) }
    }

    /// The held poll, when it is due: what changed, the writes and the reads for the page, or the keepalive after the hold.
    fn answer(&mut self, h: &Host, ns: &str) {
        let (hold, window) = (num(h, "lk_hold", 25.0), num(h, "lk_window", 8.0) as u64);
        let (maxf, maxv, maxs) = (num(h, "lk_max_frame", 262144.0) as usize, num(h, "lk_max_value", 65536.0) as usize, num(h, "lk_max_subs", 200.0) as usize);
        let allow = Self::allow(h);
        // what the seat reads of this page
        let pre = format!("{ns}::");
        let mut want: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (e, p) in h.link_keys().into_iter().filter(|(e, _)| e.starts_with(&pre)) { want.entry(e[pre.len()..].to_string()).or_default().push(p); }
        let want = J::Array(want.into_iter().map(|(e, mut ps)| { ps.sort(); ps.dedup(); json!({"eid": e, "props": ps}) }).collect());
        let epoch = self.epoch.clone();
        let Some(page) = self.pages.get_mut(ns) else { return };
        let Some(held) = page.held.as_ref() else { return };
        let want_owed = want != page.want_sent.clone().unwrap_or(json!([])) || (page.want_n > page.ack && page.want_sent.is_some());
        let wr_owed: Vec<usize> = (0..page.wr.len()).filter(|&i| page.wr[i].sent_n.map_or(true, |m| m > page.ack)).collect();
        let snap = page.out_n.saturating_sub(page.ack) >= window;
        // the values due: a subscription whose version the page has not acked (all of them after a resync); none for a hidden page (its poll is held, the seat still reaches it with what it reads and writes)
        let mut owed: Vec<(usize, String, J, usize)> = vec![];
        if !page.hidden {
            for (i, s) in page.subs.iter().enumerate().filter(|(_, s)| s.live) {
                let (v, why) = Self::value(h, s, &allow, maxs, maxv);
                let sig = format!("{}|{}", s.ver, why.clone().map_or("None".to_string(), |w| w));
                if s.ackd.as_deref() != Some(sig.as_str()) || snap {
                    let row = match &why { Some(w) => json!({"id": s.wid, "refused": w}), None => json!({"id": s.wid, "prop": s.prop, "value": v.clone().unwrap_or(J::Null)}) };
                    let size = match &why { Some(_) => 0, None => text_len(&v.unwrap_or(J::Null)) };
                    owed.push((i, sig, row, size));
                }
            }
        }
        let biggest = owed.iter().map(|o| o.3).max().unwrap_or(1).max(1);
        let take = if owed.len() * biggest <= maxf { owed.len() } else { (1..=32usize).filter(|k| k * biggest <= maxf).count().max(1) };
        owed.truncate(take);
        let due = !owed.is_empty() || !wr_owed.is_empty() || want_owed;
        if !(due || held.now || held.at.elapsed().as_secs_f64() >= hold) { return }   // a hidden page's poll is held like any other: it is how the seat reaches it (what is owed to it still releases the poll)
        let held = page.held.take().unwrap();
        let n = page.out_n + if due { 1 } else { 0 };
        let carried = n > page.out_n;
        let vals: Vec<J> = owed.iter().map(|o| o.2.clone()).collect();
        if carried { for (i, sig, _, _) in &owed { page.subs[*i].sent_n = Some(n); page.subs[*i].sent_sig = Some(sig.clone()); } }
        let wr: Vec<J> = wr_owed.iter().map(|&i| json!({"wid": page.wr[i].wid, "id": page.wr[i].id, "prop": page.wr[i].prop, "value": page.wr[i].value})).collect();
        if carried { for &i in &wr_owed { page.wr[i].sent_n = Some(n); } }
        let want_out = if want_owed { page.want_sent = Some(want.clone()); page.want_n = n; want } else { J::Null };
        page.out_n = n;
        let body = json!({"v": 1, "epoch": epoch, "n": n, "resync": snap, "reset": held.reset, "vals": vals, "want": want_out, "wr": wr});
        self.respond(h, &held.req, 200, body);
    }

    /// A page silent past its lease is gone: its subscriptions are forgotten, the link is down (a write to it is refused), and what it never answered is refused to its writers.
    fn lease(&mut self, h: &Host, ns: &str) {
        let Some(p) = self.pages.get(ns) else { return };
        let lease = if p.hidden { num(h, "lk_lease_hidden", 600.0) } else { num(h, "lk_lease", 60.0) };
        if p.heard.elapsed().as_secs_f64() < lease { return }
        let p = self.pages.remove(ns).unwrap();
        h.set_linked(ns, false);
        let vm = format!("Vm:{ns}");
        if h.exists(&vm) { h.write(&vm, "talk", json!("stale"), WRITER); h.write(&vm, "heard", json!(h.now()), WRITER); h.write(&vm, "was_hidden", json!(p.hidden), WRITER); }
        for w in p.wr { h.refuse(&w.by, format!("refused: {ns} went away before it answered the write")); }
    }
}
