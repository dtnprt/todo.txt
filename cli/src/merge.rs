//! Three-way merge of a todo.txt list that several people / programs change at the same time
//! (shared by the terminal app and the desktop app; no dependencies on other modules).
//!
//! * The lines of `local` and `server` are matched with those of `base`: same line, else same task text (ignoring `x`,
//!   dates, priority, `pri:`), else a similar text. A line changed on both sides is merged field by field.
//! * The order comes from the server. Changed lines keep their place, new sub-entries go below their parent.
//! * A line deleted on one side and changed on the other one stays.

use std::collections::{HashMap, VecDeque};

#[derive(Clone, Debug, PartialEq)]
struct Line {
    raw: String,
    done: bool,
    completed: Option<String>,
    created: Option<String>,
    priority: Option<char>,
    level: usize,
    /// Text without the head, the dashes and (completed tasks) `pri:X`.
    body: String,
}

fn dashes(s: &str) -> Option<(usize, &str)> {
    let n = s.bytes().take_while(|&b| b == b'-').count();
    ((1..=4).contains(&n) && s.as_bytes().get(n) == Some(&b' ')).then(|| (n, &s[n + 1..]))
}

fn date(s: &str) -> Option<(&str, &str)> {
    let d = s.get(..10)?;
    let ok = d.bytes().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == b'-' } else { c.is_ascii_digit() });
    (ok && s.as_bytes().get(10) == Some(&b' ')).then(|| (d, &s[11..]))
}

/// `pri:X` -> X
fn pri_word(w: &str) -> Option<char> {
    let c = w.strip_prefix("pri:")?;
    (c.len() == 1 && c.as_bytes()[0].is_ascii_uppercase()).then(|| c.as_bytes()[0] as char)
}

impl Line {
    fn parse(raw: &str) -> Line {
        let (lead, mut s) = dashes(raw).unwrap_or((0, raw));
        let mut l = Line { raw: raw.to_string(), done: false, completed: None, created: None, priority: None, level: lead, body: String::new() };
        if let Some(r) = s.strip_prefix("x ") {
            l.done = true;
            s = r;
            if let Some((d, r)) = date(s) {
                l.completed = Some(d.to_string());
                s = r;
            }
        } else {
            let b = s.as_bytes();
            if b.len() > 4 && b[0] == b'(' && b[1].is_ascii_uppercase() && b[2] == b')' && b[3] == b' ' {
                l.priority = Some(b[1] as char);
                s = &s[4..];
            }
        }
        if !l.done || l.completed.is_some() {
            if let Some((d, r)) = date(s) {
                l.created = Some(d.to_string());
                s = r;
            }
        }
        if let Some((n, r)) = dashes(s) {
            l.level = n;
            s = r;
        }
        l.body = s.to_string();
        if l.done {
            if let Some(p) = s.split(' ').find_map(pri_word) {
                l.priority = Some(p);
                l.body = s.split(' ').filter(|w| pri_word(w).is_none()).collect::<Vec<_>>().join(" ");
            }
        }
        l
    }

    fn render(&self) -> String {
        let mut s = String::new();
        if self.done {
            s.push_str("x ");
            if let Some(d) = &self.completed {
                s.push_str(&format!("{d} "));
            }
        } else if let Some(p) = self.priority {
            s.push_str(&format!("({p}) "));
        }
        if let Some(d) = self.created.as_ref().filter(|_| !self.done || self.completed.is_some()) {
            s.push_str(&format!("{d} "));
        }
        if self.level > 0 {
            s.push_str(&format!("{} ", "-".repeat(self.level)));
        }
        s.push_str(&self.body);
        if let Some(p) = self.priority.filter(|_| self.done) {
            s.push_str(&format!(" pri:{p}"));
        }
        s
    }

    /// What identifies the task: its text without state, dates and priority.
    fn key(&self) -> String {
        self.body.split_whitespace().filter(|w| pri_word(w).is_none()).collect::<Vec<_>>().join(" ")
    }
}

/// The non-blank lines of a list with the text of their parent entry.
struct List {
    lines: Vec<Line>,
    /// Index of the entry a sub-entry belongs to.
    parent: Vec<Option<usize>>,
    keys: Vec<String>,
}

impl List {
    fn new(text: &str) -> List {
        let lines: Vec<Line> = text.lines().filter(|l| !l.trim().is_empty()).map(Line::parse).collect();
        let parent = (0..lines.len()).map(|i| (0..i).rev().take_while(|_| lines[i].level > 0).find(|&j| lines[j].level < lines[i].level)).collect();
        let keys = lines.iter().map(Line::key).collect();
        List { lines, parent, keys }
    }

    fn parent_key(&self, i: usize) -> &str {
        self.parent[i].map_or("", |p| &self.keys[p])
    }
}

/// Same text for most words (an edited line).
fn similar(a: &str, b: &str) -> bool {
    let mut left: Vec<&str> = b.split_whitespace().collect();
    let n = a.split_whitespace().count().max(left.len());
    let common = a.split_whitespace().filter(|w| left.iter().position(|x| x == w).map(|p| left.swap_remove(p)).is_some()).count();
    n > 0 && common * 3 >= n * 2
}

/// For every line of `base` the matching line of `side`.
fn pair(base: &List, side: &List) -> Vec<Option<usize>> {
    let mut out = vec![None; base.lines.len()];
    let mut free = vec![true; side.lines.len()];
    let ids: [fn(&List, usize) -> String; 4] = [
        |l, i| format!("{}\n{}", l.lines[i].raw, l.parent_key(i)),
        |l, i| l.lines[i].raw.clone(),
        |l, i| format!("{}\n{}", l.keys[i], l.parent_key(i)),
        |l, i| l.keys[i].clone(),
    ];
    for id in ids {
        let mut m: HashMap<String, VecDeque<usize>> = HashMap::new();
        for j in (0..side.lines.len()).filter(|&j| free[j]) {
            m.entry(id(side, j)).or_default().push_back(j);
        }
        for (i, o) in out.iter_mut().enumerate().filter(|(_, o)| o.is_none()) {
            if let Some(j) = m.get_mut(&id(base, i)).and_then(VecDeque::pop_front) {
                *o = Some(j);
                free[j] = false;
            }
        }
    }
    for (i, o) in out.iter_mut().enumerate().filter(|(_, o)| o.is_none()) {
        let hit = (0..side.lines.len()).find(|&j| free[j] && side.lines[j].created == base.lines[i].created && similar(&base.keys[i], &side.keys[j]));
        if let Some(j) = hit {
            *o = Some(j);
            free[j] = false;
        }
    }
    out
}

/// One field: the side that changed it wins, the server when both did.
fn pick<T: PartialEq + Clone>(base: &T, local: &T, server: &T) -> T {
    if server == base { local.clone() } else { server.clone() }
}

/// A line that exists on both sides; two different new texts give two lines.
fn merge_line(b: &Line, l: &Line, s: &Line) -> Vec<String> {
    if l.raw == b.raw || l.raw == s.raw {
        return vec![s.raw.clone()];
    }
    if s.raw == b.raw {
        return vec![l.raw.clone()];
    }
    if l.body != b.body && s.body != b.body && l.body != s.body {
        return vec![s.raw.clone(), l.raw.clone()];
    }
    let m = Line {
        raw: String::new(),
        done: pick(&b.done, &l.done, &s.done),
        completed: pick(&b.completed, &l.completed, &s.completed),
        created: pick(&b.created, &l.created, &s.created),
        priority: pick(&b.priority, &l.priority, &s.priority),
        level: pick(&b.level, &l.level, &s.level),
        body: pick(&b.body, &l.body, &s.body),
    };
    // nothing but the notation differs from one side: keep that line as it is
    for side in [s, l] {
        if (Line { raw: String::new(), ..side.clone() }) == m {
            return vec![side.raw.clone()];
        }
    }
    vec![m.render()]
}

struct Out {
    raw: String,
    level: usize,
    blank: bool,
    /// The line of `local` it stands for.
    local: Option<usize>,
}

fn out(raw: String, local: Option<usize>) -> Out {
    Out { level: Line::parse(&raw).level, blank: raw.trim().is_empty(), raw, local }
}

/// Insert line `i` of `local` (new there, or changed there and deleted on the server) at the matching place.
fn insert(res: &mut Vec<Out>, local: &List, i: usize) {
    let at = |res: &[Out], k: usize| res.iter().position(|o| o.local == Some(k));
    if at(res, i).is_some() {
        return;
    }
    let level = local.lines[i].level;
    let mut pos = None;
    if let Some(p) = local.parent[i] {
        insert(res, local, p); // deleted on the server meanwhile: comes back with its new sub-entry
        let k = (p..i).rev().find(|&k| at(res, k).is_some()).unwrap_or(p);
        pos = at(res, k).map(|a| (a, k == p));
    } else if (i + 1..local.lines.len()).any(|k| local.parent[k].is_none() && at(res, k).is_some()) {
        match (0..i).rev().find_map(|k| at(res, k)) {
            Some(a) => pos = Some((a, false)),
            None => {
                res.insert(0, out(local.lines[i].raw.clone(), Some(i)));
                return;
            }
        }
    }
    let new = out(local.lines[i].raw.clone(), Some(i));
    match pos {
        Some((mut a, directly)) => {
            while !directly && a + 1 < res.len() && !res[a + 1].blank && res[a + 1].level > level {
                a += 1;
            }
            res.insert(a + 1, new);
        }
        None => res.push(new),
    }
}

/// Merge the changes base -> local into `server`.
pub fn merge3(base: &str, local: &str, server: &str) -> String {
    if local == base || local == server {
        return server.to_string();
    }
    if server == base {
        return local.to_string();
    }
    let (b, l, s) = (List::new(base), List::new(local), List::new(server));
    let (bl, bs) = (pair(&b, &l), pair(&b, &s));
    let mut base_of_l = vec![None; l.lines.len()];
    let mut base_of_s = vec![None; s.lines.len()];
    for i in 0..b.lines.len() {
        if let Some(j) = bl[i] {
            base_of_l[j] = Some(i);
        }
        if let Some(j) = bs[i] {
            base_of_s[j] = Some(i);
        }
    }
    // added on both sides: the same line below the same entry is there only once
    let mut twin: Vec<Option<usize>> = vec![None; s.lines.len()];
    let mut taken = vec![false; l.lines.len()];
    for j in (0..s.lines.len()).filter(|&j| base_of_s[j].is_none()) {
        let hit = (0..l.lines.len()).find(|&i| base_of_l[i].is_none() && !taken[i] && l.lines[i].raw == s.lines[j].raw && l.parent_key(i) == s.parent_key(j));
        if let Some(i) = hit {
            taken[i] = true;
            twin[j] = Some(i);
        }
    }
    let changed_s = |j: usize| base_of_s[j].map_or(true, |i| b.lines[i].raw != s.lines[j].raw);

    let mut res: Vec<Out> = Vec::new();
    let mut j = 0;
    for raw in server.lines() {
        if raw.trim().is_empty() {
            res.push(out(raw.to_string(), None));
            continue;
        }
        let this = j;
        j += 1;
        let Some(i) = base_of_s[this] else {
            res.push(out(raw.to_string(), twin[this]));
            continue;
        };
        match bl[i] {
            Some(k) => {
                for (n, r) in merge_line(&b.lines[i], &l.lines[k], &s.lines[this]).into_iter().enumerate() {
                    res.push(out(r, (n == 0).then_some(k)));
                }
            }
            None => {
                // deleted locally: gone, unless the server changed it or something below it
                let lv = s.lines[this].level;
                let below = (this + 1..s.lines.len()).take_while(|&c| s.lines[c].level > lv).any(|c| changed_s(c));
                if changed_s(this) || below {
                    res.push(out(raw.to_string(), None));
                }
            }
        }
    }
    for i in 0..l.lines.len() {
        let wanted = match base_of_l[i] {
            None => !taken[i],
            Some(k) => bs[k].is_none() && b.lines[k].raw != l.lines[i].raw, // changed here, deleted on the server
        };
        if wanted {
            insert(&mut res, &l, i);
        }
    }

    let nl = if server.contains("\r\n") || (server.is_empty() && local.contains("\r\n")) { "\r\n" } else { "\n" };
    res.iter().map(|o| format!("{}{nl}", o.raw)).collect()
}

#[cfg(test)]
mod tests {
    use super::merge3;

    /// Lists written with `, ` between the lines.
    fn m(base: &str, local: &str, server: &str) -> String {
        let f = |s: &str| s.split(", ").filter(|l| !l.is_empty()).map(|l| format!("{l}\n")).collect::<String>();
        merge3(&f(base), &f(local), &f(server)).lines().collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn same_task_changed_on_both_sides() {
        assert_eq!(m("Milch, Brot", "x 2026-12-23 Milch, Brot", "(A) Milch, Brot"), "x 2026-12-23 Milch pri:A, Brot");
        assert_eq!(m("Milch, Brot", "(A) Milch, Brot", "x 2026-12-23 Milch, Brot"), "x 2026-12-23 Milch pri:A, Brot");
        assert_eq!(m("(A) 2026-12-01 Milch @rewe", "x 2026-12-23 2026-12-01 Milch @rewe pri:A", "(B) 2026-12-01 Milch @rewe"), "x 2026-12-23 2026-12-01 Milch @rewe pri:B");
        // text edited here, checked off there
        assert_eq!(m("2 l Milch kaufen, Brot", "2 l Milch kaufen due:2026-12-24, Brot", "x 2026-12-23 2 l Milch kaufen, Brot"), "x 2026-12-23 2 l Milch kaufen due:2026-12-24, Brot");
    }

    #[test]
    fn both_check_off_the_same_task() {
        assert_eq!(m("Milch, Brot", "x 2026-12-23 Milch, Brot", "x 2026-12-23 Milch, Brot, Neu"), "x 2026-12-23 Milch, Brot, Neu");
        assert_eq!(m("Milch, Brot", "x 2026-12-24 Milch, Brot", "x 2026-12-23 Milch, Brot"), "x 2026-12-23 Milch, Brot");
        assert_eq!(m("x 2026-12-23 Milch pri:A, Brot", "(A) Milch, Brot", "x 2026-12-23 Milch pri:A, Brot, Neu"), "(A) Milch, Brot, Neu");
    }

    #[test]
    fn changed_lines_and_sub_entries_keep_their_place() {
        assert_eq!(m("Einkauf, - Milch, - Brot, Muell", "x 2026-12-23 Einkauf, - Milch, - Brot, Muell", "Einkauf, - Milch, - Brot, Muell, Neu"), "x 2026-12-23 Einkauf, - Milch, - Brot, Muell, Neu");
        assert_eq!(m("Einkauf, - Milch, Muell", "Einkauf, - Milch, - Eier, Muell", "Einkauf, - Milch, Muell, Neu"), "Einkauf, - Milch, - Eier, Muell, Neu");
        assert_eq!(m("Einkauf, Muell", "Einkauf, - Eier, Muell", "(A) Einkauf, - Brot, Muell"), "(A) Einkauf, - Eier, - Brot, Muell");
        // a new top-level entry does not split a group
        assert_eq!(m("A1, B1", "A1, Neu, B1", "A1, - kind, B1"), "A1, - kind, Neu, B1");
        // the same sub-entry below two different entries
        assert_eq!(m("Rewe, Aldi", "Rewe, - Milch, Aldi", "Rewe, Aldi, - Milch"), "Rewe, - Milch, Aldi, - Milch");
        assert_eq!(m("Rewe, - Milch, Aldi, - Milch", "Rewe, - Milch, Aldi, x 2026-12-23 - Milch", "Rewe, - Milch, Aldi, - Milch, Neu"), "Rewe, - Milch, Aldi, x 2026-12-23 - Milch, Neu");
    }

    #[test]
    fn deleted_on_one_side() {
        assert_eq!(m("Milch, Brot", "Brot", "Milch, Brot, Neu"), "Brot, Neu");
        assert_eq!(m("Milch, Brot", "Milch, Brot, Neu", "Brot"), "Brot, Neu");
        // changed on the other side: stays
        assert_eq!(m("Milch, Brot", "Brot", "(A) Milch, Brot"), "(A) Milch, Brot");
        assert_eq!(m("Milch, Brot, Eier", "Milch, (A) Brot, Eier", "Milch, Eier"), "Milch, (A) Brot, Eier");
        // a new sub-entry keeps (or brings back) its parent
        assert_eq!(m("Einkauf, Muell", "Muell", "Einkauf, - Milch, Muell"), "Einkauf, - Milch, Muell");
        assert_eq!(m("Einkauf, Muell", "Einkauf, - Milch, Muell", "Muell, Neu"), "Einkauf, - Milch, Muell, Neu");
    }

    #[test]
    fn equal_lines() {
        assert_eq!(m("Milch, Milch", "x 2026-12-23 Milch, Milch", "Milch, Milch, Neu"), "Milch, x 2026-12-23 Milch, Neu");
        assert_eq!(m("Milch, Milch", "Milch", "Milch, Milch, Neu"), "Milch, Neu");
        assert_eq!(m("a", "a, x1", "a, x1"), "a, x1");
        assert_eq!(m("Milch kaufen, a", "Milch kaufen heute noch, a", "Milch kaufen bald noch, a"), "Milch kaufen heute noch, Milch kaufen bald noch, a");
    }

    #[test]
    fn line_ends_blank_lines_and_order() {
        assert_eq!(merge3("a\r\nb\r\n", "a\r\nb\r\nc\r\n", "a\r\nb\r\nd\r\n"), "a\r\nb\r\nd\r\nc\r\n");
        assert_eq!(merge3("a\n", "a\nc\n", "a\r\nd\r\n"), "a\r\nd\r\nc\r\n");
        assert_eq!(merge3("a\n\nb\n", "a\n(A) b\n", "a\n\nb\nc\n"), "a\n\n(A) b\nc\n");
        // only sorted differently here: no change
        assert_eq!(m("a, b, c", "c, b, a", "a, b, c, d"), "a, b, c, d");
        assert_eq!(m("", "a", "b"), "b, a");
    }

    /// Random edits on both sides: every new line of either side survives, nothing untouched gets lost or doubled.
    #[test]
    fn random_edits_lose_nothing() {
        let mut seed = 42u64;
        let mut rnd = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for round in 0..3000 {
            let base: Vec<String> = (0..3 + rnd(8)).map(|i| format!("{}aufgabe{i}", if i > 0 && rnd(3) == 0 { "- " } else { "" })).collect();
            let mut must = Vec::new(); // task words that have to be there exactly once
            let mut sides = Vec::new();
            let mut touched = vec![false; base.len()];
            for side in ["l", "s"] {
                let mut v = base.clone();
                for n in 0..rnd(4) {
                    if rnd(2) == 0 {
                        let w = format!("neu{side}{n}");
                        v.insert(rnd(v.len() + 1), format!("{}{w}", if rnd(2) == 0 { "- " } else { "" }));
                        must.push(w);
                    } else {
                        let i = rnd(base.len());
                        if let Some(p) = v.iter().position(|x| *x == base[i]) {
                            touched[i] = true;
                            match rnd(3) {
                                0 => { v.remove(p); }
                                1 => v[p] = format!("x 2026-12-23 {}", v[p]),
                                _ => v[p] = format!("(A) {}", v[p]),
                            }
                        }
                    }
                }
                sides.push(v.join("\n") + "\n");
            }
            must.extend((0..base.len()).filter(|&i| !touched[i]).map(|i| format!("aufgabe{i}")));
            let r = merge3(&(base.join("\n") + "\n"), &sides[0], &sides[1]);
            for w in &must {
                assert_eq!(r.split_whitespace().filter(|x| x == w).count(), 1, "round {round}: {w}\nbase {base:?}\nlocal {:?}\nserver {:?}\n=> {r:?}", sides[0], sides[1]);
            }
            for i in 0..base.len() {
                assert!(r.split_whitespace().filter(|x| *x == format!("aufgabe{i}")).count() <= 1, "round {round}: doubled\n{base:?}\n{sides:?}\n{r}");
            }
        }
    }
}
