//! THE CHANGE LOG (#1143, docs/graph-link.md): a numbered log of the entities whose properties changed, read by the peer links. Every change of an entity's properties (a load, a write, a removal,
//! a port value) appends the entity's id; each link keeps its own CURSOR (the number of the next entry it has not read), so a link publishes only what changed since its cursor and holds no copy of the
//! entities. An entry is dropped only when every reader has read it (a log with no reader appends nothing: a link that opens gets the whole state first and follows the log from there), so a burst of
//! any size loses nothing; it is unbounded until read. The journal (`c_journal`) cannot serve: it holds the OUTSIDE writes only, not what a setter or a getter wrote. The empty id is the entry for
//! "the set of exported entities may have changed" (a pack was loaded or dropped): a reader looks at every exported entity's membership, not at its values.
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

#[derive(Default)]
struct St {
    /// the number of `ids[0]`
    first: u64,
    ids: VecDeque<String>,
    /// reader -> the number of the next entry it reads
    readers: HashMap<u64, u64>,
    next_reader: u64,
    /// entity -> how many times it changed while a reader was open (its revision on the wire; an entity never logged is at 1, a changed one above it)
    revs: HashMap<String, f64>,
}
impl St {
    fn trim(&mut self) {
        let end = self.first + self.ids.len() as u64;
        let upto = self.readers.values().copied().min().unwrap_or(end);
        while self.first < upto { self.ids.pop_front(); self.first += 1; }
    }
}

#[derive(Default)]
pub struct ChangeLog { st: Mutex<St>, mute: std::sync::atomic::AtomicBool }
impl ChangeLog {
    fn g(&self) -> std::sync::MutexGuard<'_, St> { self.st.lock().unwrap_or_else(|e| e.into_inner()) }
    /// An entity's properties changed (the empty id: the exported set may have).
    pub fn note(&self, eid: &str) {
        if self.mute.load(std::sync::atomic::Ordering::Relaxed) { return; }
        let mut s = self.g();
        if s.readers.is_empty() { return; }
        s.ids.push_back(eid.to_string());
        if !eid.is_empty() { let r = s.revs.entry(eid.to_string()).or_insert(1.0); *r += 1.0; }
    }
    /// While set nothing is logged: an entity read back from its stored row (it was unloaded, its values did not change).
    pub fn mute(&self, on: bool) { self.mute.store(on, std::sync::atomic::Ordering::Relaxed); }
    /// A reader begins at the end of the log. -> its id.
    pub fn open(&self) -> u64 {
        let mut s = self.g();
        s.next_reader += 1;
        let (id, end) = (s.next_reader, s.first + s.ids.len() as u64);
        s.readers.insert(id, end);
        id
    }
    /// What the reader has not read, each entity once, in order of first change; its cursor moves to the end. Empty for a reader that is not open.
    pub fn read(&self, reader: u64) -> Vec<String> {
        let mut s = self.g();
        let Some(&from) = s.readers.get(&reader) else { return vec![] };
        let end = s.first + s.ids.len() as u64;
        let mut seen = std::collections::HashSet::new();
        let out: Vec<String> = s.ids.iter().skip((from - s.first) as usize).filter(|e| seen.insert(e.as_str())).cloned().collect();
        s.readers.insert(reader, end);
        s.trim();
        out
    }
    /// The reader goes (its link ended): what only it had not read is dropped.
    pub fn close(&self, reader: u64) { let mut s = self.g(); s.readers.remove(&reader); s.trim(); if s.readers.is_empty() { s.revs.clear(); } }
    /// The entity's revision on the wire.
    pub fn rev(&self, eid: &str) -> f64 { self.g().revs.get(eid).copied().unwrap_or(1.0) }
    /// How many entries are held (what no reader has read yet, or not every reader).
    pub fn len(&self) -> usize { self.g().ids.len() }
    pub fn readers(&self) -> usize { self.g().readers.len() }
}
