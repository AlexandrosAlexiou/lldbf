//! Breakpoints. LLDB holds the truth about them: besides the ones placed from the UI it has those
//! typed into its console, and it may move, resolve, disable or delete any of them. So after
//! anything that can change them we ask LLDB for its list and mirror it.

use std::path::Path;

use serde_json::{Value, json};

use super::{App, Ask, Tab};

#[derive(Clone, PartialEq, Debug)]
pub enum BpKind {
    /// Source line. Set through the adapter, which evaluates conditions in the program's language.
    Line(String, usize),
    /// Instruction address, `0x...`.
    Addr(String),
    /// Break on write: adapter data id and a label for display.
    Data(String, String),
    /// Function name: in the program itself if it has such a function, else in any library.
    Func(String),
    /// Made in the LLDB console; the text is LLDB's description of it.
    Lldb(String),
}

impl BpKind {
    /// Created and deleted with LLDB itself rather than through the adapter's breakpoint sets.
    fn lldb_owned(&self) -> bool {
        matches!(self, BpKind::Func(_) | BpKind::Lldb(_))
    }
}

/// What can be edited about a breakpoint.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BpEdit {
    Cond,
    Hit,
    Log,
}

pub struct Bp {
    pub kind: BpKind,
    pub cond: String,
    /// The first hit to stop at; 0 stops at every one.
    pub from_hit: u32,
    /// Printed instead of stopping, if not empty; `{expr}` in it is replaced with the value. Lines only.
    pub log: String,
    pub on: bool,
    /// LLDB found a place for it.
    pub verified: bool,
    /// LLDB's id; 0 while it does not exist there.
    pub id: i64,
    pub hits: u64,
    /// Deletes itself when hit.
    pub once: bool,
    /// Source position LLDB resolved it to.
    pub loc: Option<(String, usize)>,
}

impl Bp {
    pub fn new(kind: BpKind) -> Bp {
        Bp { kind, cond: String::new(), from_hit: 0, log: String::new(), on: true, verified: false, id: 0, hits: 0, once: false, loc: None }
    }

    /// The source line it sits on: where the gutter shows it.
    pub fn place(&self) -> Option<(&str, usize)> {
        match (&self.kind, &self.loc) {
            (BpKind::Line(path, line), _) | (_, Some((path, line))) => Some((path, *line)),
            _ => None,
        }
    }
}

/// "Break when this is thrown" switches offered by the adapter.
pub struct Exc {
    pub filter: String,
    pub label: String,
    pub on: bool,
}

/// The adapter takes breakpoints in complete sets: all of one file, all addresses, all watchpoints.
fn same_set(a: &BpKind, b: &BpKind) -> bool {
    match (a, b) {
        (BpKind::Line(p, _), BpKind::Line(q, _)) => p == q,
        (BpKind::Addr(_), BpKind::Addr(_)) | (BpKind::Data(..), BpKind::Data(..)) => true,
        _ => false,
    }
}

impl App {
    /// A change to LLDB's breakpoints, made through the helper: once it is through, the list is read again.
    /// Until then `merge` must not mistake what is being created or deleted for console-made breakpoints.
    fn change(&mut self, operation: Value, reply: impl FnOnce(&mut App, Result<Value, String>) + 'static) {
        self.bp_changes += 1;
        self.helper(operation, |app, res| {
            app.bp_changes -= 1;
            reply(app, res);
            app.refresh_bps();
        });
    }

    /// Mirrors LLDB's breakpoint list. Calls made while one is under way are folded into a single further one.
    pub(super) fn refresh_bps(&mut self) {
        if !self.live {
            return;
        }
        if self.bp_listing {
            self.bp_stale = true;
            return;
        }
        self.bp_listing = true;
        self.helper(json!({"op": "breakpoints"}), |app, res| {
            app.bp_listing = false;
            match res {
                Ok(list) => app.merge_bps(&list),
                // Dropped by the adapter because the program was resumed meanwhile: ask again.
                Err(e) if e.contains("cancel") => app.bp_stale = true,
                Err(_) => {}
            }
            if std::mem::take(&mut app.bp_stale) {
                app.refresh_bps();
            }
        });
    }

    /// Brings `bps` in line with `list`, the helper's account of LLDB's breakpoints.
    pub(super) fn merge_bps(&mut self, list: &Value) {
        let Some(list) = list.as_array() else { return };
        // The lldb-dap of LLVM 20 and older (Xcode 16) does not say which breakpoints its exception switches
        // made. Then they have to be told by LLDB's wording, "Exception breakpoint (...)" or "Swift Error breakpoint ...".
        let unnamed = self.exc_ids.is_empty() && self.excs.iter().any(|e| e.on);
        let of_switch = |desc: &str| unnamed && (desc.starts_with("Exception breakpoint") || desc.contains("Error breakpoint"));
        let listed = |id: i64| list.iter().any(|e| e["id"] == id);
        // Gone from LLDB: deleted in its console, or a one-shot that fired.
        // (Watchpoints are not in this list, so data breakpoints are left alone.)
        self.bps.retain(|b| b.id == 0 || matches!(b.kind, BpKind::Data(..)) || listed(b.id));
        for e in list {
            let id = e["id"].as_i64().unwrap_or(0);
            // Exception breakpoints are shown as the switches below the list.
            if self.exc_ids.iter().any(|x| x.0 == id) {
                continue;
            }
            let i = match self.bps.iter().position(|b| b.id == id) {
                Some(i) => i,
                // Not one of ours, so it was made in the console; unless we are in the middle of a change ourselves.
                None if self.bp_changes == 0 => {
                    // "SBBreakpoint: id = 4, file = 'a.c', line = 9, exact_match = 0" without its first part.
                    let desc = e["desc"].as_str().unwrap_or("");
                    let desc = desc.split_once(", ").map_or(desc, |d| d.1);
                    if of_switch(desc) {
                        continue;
                    }
                    self.bps.push(Bp { id, ..Bp::new(BpKind::Lldb(desc.to_string())) });
                    self.bps.len() - 1
                }
                None => continue,
            };
            let loc = e["file"].as_str().zip(e["line"].as_u64()).filter(|l| l.1 > 0).map(|(file, line)| (self.cfg.local_path(file), line as usize));
            let b = &mut self.bps[i];
            b.on = e["on"] == true;
            b.once = e["once"] == true;
            b.hits = e["hits"].as_u64().unwrap_or(0);
            b.verified = e["locs"].as_u64().unwrap_or(0) > 0;
            match &mut b.kind {
                // LLDB moves a breakpoint to the nearest line that has code.
                BpKind::Line(path, line) => {
                    if let Some((file, n)) = &loc
                        && Path::new(file).file_name() == Path::new(path).file_name()
                    {
                        *line = *n;
                    }
                }
                BpKind::Addr(_) | BpKind::Data(..) => {}
                // These keep their condition in LLDB, where the console can change it too.
                BpKind::Func(_) | BpKind::Lldb(_) => {
                    b.cond = e["cond"].as_str().unwrap_or("").to_string();
                    b.loc = loc;
                }
            }
        }
        // Two line breakpoints may have been moved onto the same line.
        let mut seen: Vec<BpKind> = Vec::new();
        self.bps.retain(|b| {
            !matches!(b.kind, BpKind::Line(..))
                || (!seen.contains(&b.kind) && {
                    seen.push(b.kind.clone());
                    true
                })
        });
    }

    /// Hands every breakpoint we know to a fresh LLDB session.
    pub(super) fn send_all_bps(&mut self) {
        let mut sets: Vec<BpKind> = Vec::new();
        let mut funcs = Vec::new();
        for b in &self.bps {
            match &b.kind {
                BpKind::Func(name) => funcs.push(name.clone()),
                kind if !sets.iter().any(|s| same_set(s, kind)) => sets.push(kind.clone()),
                _ => {}
            }
        }
        for set in &sets {
            self.sync(set);
        }
        for name in &funcs {
            self.create_func(name);
        }
        self.sync_excs();
    }

    /// Sends the adapter the whole set that `of` belongs to, and records what LLDB made of it.
    pub(super) fn sync(&mut self, of: &BpKind) {
        if !self.live || of.lldb_owned() {
            return;
        }
        // A switched-off watchpoint is simply left out. The others are always sent, and switched off in LLDB, so they keep their identity.
        let set: Vec<&Bp> = self.bps.iter().filter(|b| same_set(&b.kind, of) && (b.on || !matches!(b.kind, BpKind::Data(..)))).collect();
        let kinds: Vec<BpKind> = set.iter().map(|b| b.kind.clone()).collect();
        let list: Vec<Value> = set
            .iter()
            .map(|b| {
                let mut request = match &b.kind {
                    BpKind::Line(_, line) => json!({"line": line}),
                    BpKind::Addr(addr) => json!({"instructionReference": addr}),
                    BpKind::Data(id, _) => json!({"dataId": id, "accessType": "write"}),
                    BpKind::Func(_) | BpKind::Lldb(_) => Value::Null,
                };
                if !b.cond.is_empty() {
                    request["condition"] = json!(b.cond);
                }
                if b.from_hit > 0 {
                    request["hitCondition"] = json!(b.from_hit.to_string());
                }
                if !b.log.is_empty() {
                    request["logMessage"] = json!(b.log);
                }
                request
            })
            .collect();
        let (cmd, args) = match of {
            BpKind::Line(path, _) => ("setBreakpoints", json!({"source": {"path": path}, "breakpoints": list})),
            BpKind::Addr(_) => ("setInstructionBreakpoints", json!({"breakpoints": list})),
            _ => ("setDataBreakpoints", json!({"breakpoints": list})),
        };
        self.bp_changes += 1;
        self.req_res(cmd, args, false, move |app, res| {
            app.bp_changes -= 1;
            let body = res.unwrap_or_else(|e| {
                app.print(super::Cat::Err, &format!("{e}\n"));
                Value::Null
            });
            let mut off = Vec::new();
            for (kind, r) in kinds.iter().zip(body["breakpoints"].as_array().into_iter().flatten()) {
                if let Some(b) = app.bps.iter_mut().find(|b| &b.kind == kind) {
                    b.verified = r["verified"] == true;
                    b.id = r["id"].as_i64().unwrap_or(0);
                    if !b.on && !matches!(b.kind, BpKind::Data(..)) {
                        off.push(b.id);
                    }
                }
            }
            if !off.is_empty() {
                app.change(json!({"op": "enable", "ids": off, "on": false}), |_, _| {});
            }
            app.refresh_bps();
        });
    }

    pub(super) fn sync_excs(&mut self) {
        let on: Vec<&Exc> = self.excs.iter().filter(|e| e.on).collect();
        let filters: Vec<&str> = on.iter().map(|e| e.filter.as_str()).collect();
        let labels: Vec<String> = on.iter().map(|e| e.label.clone()).collect();
        self.bp_changes += 1;
        self.req_res("setExceptionBreakpoints", json!({"filters": filters}), false, |app, res| {
            app.bp_changes -= 1;
            // One breakpoint per filter, in the order sent.
            let body = res.unwrap_or_default();
            let ids = body["breakpoints"].as_array().into_iter().flatten().map(|b| b["id"].as_i64().unwrap_or(0));
            app.exc_ids = ids.zip(labels).collect();
            app.refresh_bps();
        });
    }

    /// Creates the LLDB breakpoint for function breakpoint `name`.
    fn create_func(&mut self, name: &str) {
        let kind = BpKind::Func(name.to_string());
        let Some(b) = self.bps.iter().find(|b| b.kind == kind).filter(|_| self.live) else { return };
        // A plain name such as `add` also exists in system libraries, and stopping there is never what was meant.
        // So the helper takes the program's own function if it has one, and only otherwise wherever the name turns up.
        let operation = json!({"op": "function", "name": name, "cond": b.cond, "hit": b.from_hit, "on": b.on});
        self.change(operation, move |app, res| {
            let id = res.ok().and_then(|id| id.as_i64()).unwrap_or(0);
            match app.bps.iter_mut().find(|b| b.kind == kind) {
                Some(b) => b.id = id,
                // Removed again before LLDB got round to it.
                None => app.change(json!({"op": "delete", "ids": [id]}), |_, _| {}),
            }
        });
    }

    pub(super) fn add_bp(&mut self, kind: BpKind) {
        self.bps.push(Bp::new(kind.clone()));
        match &kind {
            BpKind::Func(name) => self.create_func(name),
            _ => self.sync(&kind),
        }
    }

    pub(super) fn delete_bp(&mut self, i: usize) {
        let b = self.bps.remove(i);
        // Keep the list selection on a row that exists.
        let last = (self.bps.len() + self.excs.len()).saturating_sub(1);
        self.bp_list.select(self.bp_list.selected().map(|sel| sel.min(last)));
        if !b.kind.lldb_owned() {
            self.sync(&b.kind);
        } else if b.id != 0 && self.live {
            self.change(json!({"op": "delete", "ids": [b.id]}), |_, _| {});
        }
    }

    /// Adds the breakpoint, or removes it if it is there already.
    pub(super) fn toggle_bp(&mut self, kind: BpKind) {
        match self.bps.iter().position(|b| b.kind == kind) {
            Some(i) => self.delete_bp(i),
            None => self.add_bp(kind),
        }
    }

    /// Index of the breakpoint the gutter shows on a line of the current view, whoever made it.
    pub fn bp_on_line(&self, line: usize) -> Option<usize> {
        let kind = self.line_bp(line)?;
        self.bps.iter().position(|b| match &kind {
            BpKind::Line(path, n) => b.place() == Some((path.as_str(), *n)),
            _ => b.kind == kind,
        })
    }

    /// `b` on a source or disassembly line: removes what is there, or adds a breakpoint.
    pub(super) fn toggle_line(&mut self, line: usize) {
        match (self.bp_on_line(line), self.line_bp(line)) {
            (Some(i), _) => self.delete_bp(i),
            (None, Some(kind)) => self.add_bp(kind),
            _ => {}
        }
    }

    /// Asks for a new condition, hit or message of the breakpoint selected in the list or on the cursor line;
    /// on a line without one, for those of a new breakpoint.
    pub(super) fn ask_bp(&mut self, edit: BpEdit) {
        let in_list = self.tab() == Tab::Breaks;
        let at = if in_list { self.bp_list.selected().or(Some(0)) } else { self.bp_on_line(self.cursor) };
        let new = self.line_bp(self.cursor).filter(|_| !in_list).map(Bp::new);
        let Some(b) = at.and_then(|i| self.bps.get(i)).or(new.as_ref()) else { return };
        if edit == BpEdit::Log && !matches!(b.kind, BpKind::Line(..)) {
            self.msg = "only a breakpoint on a source line can print a message".into();
            return;
        }
        let current = match edit {
            BpEdit::Cond => b.cond.clone(),
            BpEdit::Hit if b.from_hit == 0 => String::new(),
            BpEdit::Hit => b.from_hit.to_string(),
            BpEdit::Log => b.log.clone(),
        };
        self.ask(Ask::Bp(b.kind.clone(), edit), &current);
    }

    /// Changes breakpoint `kind`, creating a line breakpoint that does not exist yet.
    pub(super) fn edit_bp(&mut self, kind: &BpKind, edit: BpEdit, text: String) {
        let hit = if text.trim().is_empty() { Ok(0) } else { text.trim().parse() };
        if edit == BpEdit::Hit && hit.is_err() {
            self.msg = format!("not a number of hits: {text}");
            return;
        }
        if !self.bps.iter().any(|b| b.kind == *kind) {
            self.bps.push(Bp::new(kind.clone()));
        }
        let Some(b) = self.bps.iter_mut().find(|b| b.kind == *kind) else { return };
        match edit {
            BpEdit::Cond => b.cond = text,
            BpEdit::Hit => b.from_hit = hit.unwrap_or(0),
            BpEdit::Log => b.log = text,
        }
        if !kind.lldb_owned() {
            self.sync(kind);
        } else if b.id != 0 && self.live {
            let operation = json!({"op": "condition", "id": b.id, "cond": b.cond, "hit": b.from_hit});
            self.change(operation, |_, _| {});
        }
    }

    /// Space in the Breakpoints tab. Its rows are the breakpoints and, below them, the exception switches.
    pub(super) fn toggle_listed(&mut self) {
        let (i, live) = (self.bp_list.selected().unwrap_or(0), self.live);
        if let Some(b) = self.bps.get_mut(i) {
            let (kind, id, on) = (b.kind.clone(), b.id, !b.on);
            if matches!(kind, BpKind::Data(..)) {
                b.on = on;
                self.sync(&kind);
            } else if id != 0 && live {
                // Switched in LLDB itself; the list read afterwards shows the result.
                self.change(json!({"op": "enable", "ids": [id], "on": on}), |_, _| {});
            } else {
                // Not in LLDB yet: remembered until it is created.
                b.on = on;
            }
        } else if let Some(e) = self.excs.get_mut(i - self.bps.len()) {
            e.on = !e.on;
            self.sync_excs();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Config;

    /// An app with a session that is "live" but has no adapter behind it: requests go nowhere.
    fn app(bps: Vec<Bp>) -> App {
        let mut app = App::new(Config::default(), "/nonexistent".into(), std::sync::mpsc::channel().0, bps);
        app.live = true;
        app
    }

    fn entry(id: i64, desc: &str, file: Option<&str>, line: u64) -> Value {
        json!({"id": id, "on": true, "once": false, "cond": "", "hits": 0, "locs": 1, "desc": format!("SBBreakpoint: id = {id}, {desc}"), "file": file, "line": line})
    }

    fn with_id(kind: BpKind, id: i64) -> Bp {
        Bp { id, ..Bp::new(kind) }
    }

    #[test]
    fn mirrors_lldb_state_onto_known_breakpoints() {
        let mut app = app(vec![with_id(BpKind::Line("/src/a.c".into(), 9), 1), with_id(BpKind::Func("add".into()), 2)]);
        let mut line = entry(1, "file = '/src/a.c', line = 9, exact_match = 0", Some("/src/a.c"), 10);
        line["on"] = json!(false);
        line["hits"] = json!(3);
        line["cond"] = json!("native");
        let mut func = entry(2, "name = 'add', module = prog", Some("/src/a.c"), 4);
        func["cond"] = json!("a > 1");
        func["locs"] = json!(0);
        app.merge_bps(&json!([line, func]));

        assert_eq!(app.bps.len(), 2);
        // The line breakpoint follows LLDB to the line with code, and takes its on/off state and hit count...
        assert_eq!(app.bps[0].kind, BpKind::Line("/src/a.c".into(), 10));
        assert!(!app.bps[0].on && app.bps[0].verified);
        assert_eq!(app.bps[0].hits, 3);
        // ...but keeps its own condition, which the adapter evaluates, not LLDB.
        assert_eq!(app.bps[0].cond, "");
        // The function breakpoint lives in LLDB entirely.
        assert_eq!((app.bps[1].cond.as_str(), app.bps[1].verified), ("a > 1", false));
        assert_eq!(app.bps[1].place(), Some(("/src/a.c", 4)));
    }

    #[test]
    fn adopts_console_breakpoints_and_drops_deleted_ones() {
        let mut app = app(vec![with_id(BpKind::Line("/src/a.c".into(), 9), 1), Bp::new(BpKind::Line("/src/a.c".into(), 20))]);
        app.exc_ids = vec![(7, "C++: on throw".into())];
        let mut once = entry(5, "name = 'main'", Some("/src/a.c"), 30);
        once["once"] = json!(true);
        app.merge_bps(&json!([entry(4, "file = 'a.c', line = 12, exact_match = 0", Some("/src/a.c"), 12), once, entry(7, "Exception breakpoint", None, 0)]));

        let kinds: Vec<&BpKind> = app.bps.iter().map(|b| &b.kind).collect();
        // Breakpoint 1 is gone from LLDB, so it goes; the one not created yet (id 0) stays; 4 and 5 are new; 7 is an exception switch.
        assert_eq!(
            kinds,
            [&BpKind::Line("/src/a.c".into(), 20), &BpKind::Lldb("file = 'a.c', line = 12, exact_match = 0".into()), &BpKind::Lldb("name = 'main'".into())]
        );
        assert_eq!(app.bps[1].place(), Some(("/src/a.c", 12)));
        assert!(app.bps[2].once);

        // Deleted in the console: gone here too.
        app.merge_bps(&json!([]));
        assert_eq!(app.bps.len(), 1);
    }

    #[test]
    fn recognises_the_breakpoints_of_exception_switches_by_their_wording() {
        let list = json!([
            entry(1, "Swift Error breakpoint using: name = 'swift_willThrow'", None, 0),
            entry(2, "Exception breakpoint (catch: off throw: on)", None, 0),
            entry(3, "name = 'on_error'", None, 0)
        ]);
        let switch = || vec![Exc { filter: "swift_throw".into(), label: "Swift Throw".into(), on: true }];
        // An adapter that did not name them: only the third is somebody's own.
        let mut app = app(vec![]);
        app.excs = switch();
        app.merge_bps(&list);
        assert_eq!(app.bps.iter().map(|b| b.id).collect::<Vec<_>>(), [3]);
        // One that did: anything else of the kind was made in the console, and is listed.
        app.exc_ids = vec![(1, "Swift Throw".into())];
        app.merge_bps(&list);
        assert_eq!(app.bps.iter().map(|b| b.id).collect::<Vec<_>>(), [3, 2]);
    }

    #[test]
    fn console_breakpoints_are_carried_into_a_new_session() {
        let at = |file: &str, line| Some((file.to_string(), line));
        let mut app = app(vec![
            Bp { loc: at("/src/a.c", 9), ..with_id(BpKind::Lldb("name = 'helper'".into()), 3) },
            Bp { loc: at("/src/a.c", 5), cond: "x > 1".into(), ..with_id(BpKind::Lldb("file = 'a.c', line = 5, exact_match = 0".into()), 4) },
            with_id(BpKind::Lldb("regex = '^handle_'".into()), 5),
            with_id(BpKind::Line("/src/a.c".into(), 5), 1),
            with_id(BpKind::Data("id".into(), "total".into()), 7),
        ]);
        // (There is no adapter to start here; what counts is what the list looks like for the next one.)
        app.start(true);
        let kinds: Vec<&BpKind> = app.bps.iter().map(|b| &b.kind).collect();
        // By name where it had one, by resolved position where it was a file and line; what we cannot
        // express is dropped, as is the line breakpoint that would now be there twice.
        assert_eq!(kinds, [&BpKind::Func("helper".into()), &BpKind::Line("/src/a.c".into(), 5), &BpKind::Data("id".into(), "total".into())]);
        assert_eq!(app.bps[1].cond, "x > 1");
        assert!(app.bps.iter().all(|b| b.id == 0 && !b.verified));
    }

    #[test]
    fn does_not_adopt_while_a_change_is_under_way() {
        // We just deleted breakpoint 3 locally; a list read before LLDB heard of it still has it.
        let mut app = app(vec![]);
        app.bp_changes = 1;
        app.merge_bps(&json!([entry(3, "file = 'a.c', line = 12, exact_match = 0", Some("/src/a.c"), 12)]));
        assert!(app.bps.is_empty());
    }

    #[test]
    fn merges_line_breakpoints_moved_onto_the_same_line() {
        let mut app = app(vec![with_id(BpKind::Line("/src/a.c".into(), 9), 1), with_id(BpKind::Line("/src/a.c".into(), 10), 2)]);
        // A location in another file (an inlined header function, say) does not rename the breakpoint.
        app.merge_bps(&json!([entry(1, "", Some("/src/a.c"), 11), entry(2, "", Some("/usr/include/x.h"), 77)]));
        assert_eq!(app.bps.iter().map(|b| &b.kind).collect::<Vec<_>>(), [&BpKind::Line("/src/a.c".into(), 11), &BpKind::Line("/src/a.c".into(), 10)]);
        app.merge_bps(&json!([entry(1, "", Some("/src/a.c"), 11), entry(2, "", Some("/src/a.c"), 11)]));
        assert_eq!(app.bps.len(), 1);
    }

    #[test]
    fn finds_the_breakpoint_on_a_source_line() {
        let mut app = app(vec![Bp::new(BpKind::Line("/src/a.c".into(), 3)), Bp { loc: Some(("/src/a.c".into(), 5)), ..Bp::new(BpKind::Func("add".into())) }]);
        app.src = "/src/a.c".into();
        assert_eq!((app.bp_on_line(2), app.bp_on_line(4), app.bp_on_line(5)), (Some(0), Some(1), None));
        app.src = "/src/b.c".into();
        assert_eq!(app.bp_on_line(2), None);
    }
}
