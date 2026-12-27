//! `cron_next(schedule, after)` (#1143, operator 2026-12-27): the one cron. The rules are those of the cron pack of the membrane repository (`membrane/packs/cron.c1f`), read line by line:
//! five fields `minute hour day-of-month month day-of-week` (lists, ranges, steps, `*`; numbers only; day-of-week 0-7 with 0 and 7 Sunday; both day fields restricted: either matches) or `@every <n><unit>`.
//! The wall time is the seat's local zone (`clock::broken`); a day matches by its local calendar and its times become instants by `clock::from_wall`
//! (see `next`: a skipped time fires after the gap, a repeated one at its first occurrence; the pack's own rule is not kept). The reasons of a refused schedule are the pack's `problem` texts.

const NAMES: [&str; 5] = ["minute", "hour", "day-of-month", "month", "day-of-week"];
const LIMITS: [(i64, i64); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
/// the search: days after the day of `after`, up to 1462 (about 4 years: a 29 February is found)
const FAR: i64 = 1462;

enum Plan { Every(i64), Fields { sets: [Vec<bool>; 5], dom_star: bool, dow_star: bool, tod: Vec<i64> } }

fn int(t: &str) -> Option<i64> { if !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()) { t.parse().ok() } else { None } }
fn before<'a>(t: &'a str, sep: char) -> &'a str { t.split_once(sep).map_or(t, |x| x.0) }
fn after_of<'a>(t: &'a str, sep: char) -> &'a str { t.split_once(sep).map_or("", |x| x.1) }

/// The schedule read: the plan, or the reason it is refused (the pack's `problem`, but for the one that needs a start: a date that never comes).
fn read(schedule: &str) -> Result<Plan, String> {
    let text = schedule.trim();
    if text.is_empty() { return Err("a Cron needs a schedule: 5 cron fields (minute hour day-of-month month day-of-week) or @every <n><unit>, e.g. */5 * * * * or @every 30s".into()); }
    let is_every = text.starts_with("@every ");
    if text.starts_with('@') && !is_every { return Err(format!("unknown schedule {text}: the only @-form is @every <n><unit> (unit s, m, h or d), e.g. @every 30s")); }
    if is_every {
        let rest = text["@every".len()..].trim();
        let (n, u) = (rest.get(..rest.len().saturating_sub(1)).and_then(int), rest.chars().last());
        let unit = match u { Some('s') => 1, Some('m') => 60, Some('h') => 3600, Some('d') => 86400, _ => 0 };
        return match n { Some(n) if n >= 1 && unit > 0 => Ok(Plan::Every(n * unit)), _ => Err(format!("bad @every {rest}: write a whole number above 0 and a unit s, m, h or d, e.g. @every 30s")) };
    }
    let w: Vec<&str> = text.split_whitespace().collect();
    if w.len() != 5 { return Err(format!("a cron schedule has 5 fields (minute hour day-of-month month day-of-week), this one has {}: {text}", w.len())); }
    let mut sets: [Vec<bool>; 5] = Default::default();
    for i in 0..5 {
        let (lo, hi) = LIMITS[i];
        let mut set = vec![false; 60];
        let words: Vec<String> = w[i].replace(',', " ").split_whitespace().map(String::from).collect();
        let comma = w[i].contains(",,") || w[i].starts_with(',') || w[i].ends_with(',');
        let mut bad: Option<String> = None;
        for p in &words {
            let q = before(p, '/');
            let a = if q == "*" { Some(lo) } else { int(before(q, '-')) };
            let b = if q == "*" { Some(hi) } else if q.contains('-') { int(after_of(q, '-')) } else if p.contains('/') { Some(hi) } else { int(q) };
            let s = if p.contains('/') { int(after_of(p, '/')) } else { Some(1) };
            match (a, b, s) {
                (Some(a), Some(b), Some(s)) if a >= lo && b <= hi && a <= b && s >= 1 => {
                    for v in 0..60i64 { if v >= lo && v <= hi && v >= a && v <= b && (v - a) % s == 0 { set[(if i == 4 && v == 7 { 0 } else { v }) as usize] = true; } }
                }
                _ => { if bad.is_none() { bad = Some(format!("{}: {}", NAMES[i], p)); } }
            }
        }
        if bad.is_none() && comma { bad = Some(format!("{}: {}", NAMES[i], w[i])); }
        if let Some(b) = bad { return Err(format!("bad cron field {b} (lists 1,2 ranges 1-5 steps */5 or *; minute 0-59, hour 0-23, day-of-month 1-31, month 1-12, day-of-week 0-7)")); }
        sets[i] = set;
    }
    let tod: Vec<i64> = (0..60).filter(|&h| sets[1][h as usize]).flat_map(|h| (0..60).filter(|&m| sets[0][m as usize]).map(move |m| h * 60 + m)).collect();
    Ok(Plan::Fields { sets, dom_star: w[2].starts_with('*'), dow_star: w[4].starts_with('*'), tod })
}

/// Does the local day match: its month, and its day of month and weekday (either when both are restricted, both when not).
fn day_matches(sets: &[Vec<bool>; 5], dom_star: bool, dow_star: bool, month: i64, day: i64, days: i64) -> bool {
    let dow = (days + 4).rem_euclid(7);   // day number 0 was a Thursday
    let (dom_ok, dow_ok) = (sets[2][day as usize], sets[4][dow as usize]);
    sets[3][month as usize] && if !dom_star && !dow_star { dom_ok || dow_ok } else { dom_ok && dow_ok }
}

/// The refusal of a schedule, or None when it is read (a date that never comes is found only by a search from a start: `next`).
pub fn check(schedule: &str) -> Result<(), String> { read(schedule).map(|_| ()) }

/// The next epoch second STRICTLY after `after` that matches `schedule`, or why there is none. An `@every` is `after + n * unit`.
/// A day matches by its local calendar; its wall times become instants by `clock::from_wall`: a time the clock skips fires at the first instant after the gap (once: the answer is strictly after), a
/// time that happens twice at its first occurrence (proposal, not approved; the cron pack's noon-offset rule is not kept).
pub fn next(schedule: &str, after: f64) -> Result<f64, String> {
    let (sets, dom_star, dow_star, tod) = match read(schedule)? { Plan::Every(n) => return Ok(after + n as f64), Plan::Fields { sets, dom_star, dow_star, tod } => (sets, dom_star, dow_star, tod) };
    let l0 = crate::clock::broken(after);
    let wall0 = after.floor() as i64 + l0.offset;                      // `after` as local wall seconds
    let mut tod = tod; tod.sort();
    for k in 0..=FAR {
        let days = l0.days + k;
        let (month, day) = crate::clock::date_of(days);
        if !day_matches(&sets, dom_star, dow_star, month, day, days) { continue; }
        // a wall time more than a few hours before `after` cannot be after it: the search starts there (the zone's offset moves by hours at most)
        let skip = if k == 0 { tod.partition_point(|&t| days * 86400 + t * 60 + 14400 < wall0) } else { 0 };
        for &t in &tod[skip..] {
            let u = crate::clock::from_wall(days, t);
            if (u as f64) > after { return Ok(u as f64); }
        }
    }
    Err(format!("this schedule matches no day within about 4 years (a date like 31 Feb never comes): {}", schedule.trim()))
}
