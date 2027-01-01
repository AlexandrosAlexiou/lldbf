//! Debugger state and behaviour: reacts to key presses and to messages from the adapter.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use ratatui::widgets::ListState;
use serde_json::{Value, json};

use crate::dap::Dap;
use crate::highlight;

mod breakpoints;
pub use breakpoints::{Bp, BpEdit, BpKind, Exc};

pub enum Msg {
    Input(Event),
    /// A message from the adapter of the given session.
    Dap(u64, Value),
    /// The adapter of the given session closed its output.
    Closed(u64),
    /// The terminal is gone.
    Hangup,
}

/// The debug adapter that drives LLDB.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Backend {
    /// CodeLLDB with the LLDB it brings along: C, C++, Objective-C, Rust.
    #[default]
    CodeLldb,
    /// `lldb-dap` as shipped with Xcode or a Swift toolchain. Its LLDB knows Swift too.
    LldbDap,
}

/// Python loaded into the LLDB behind lldb-dap, which has no counterpart to our own adapter's `_frontend` request.
const HELPER: &str = include_str!("../scripts/lldb_dap.py");

/// What a command printed. The lldb-dap of LLVM 20 and older (Xcode 16) starts its reply with the prompt and the command.
fn without_echo<'a>(output: &'a str, command: &str) -> &'a str {
    match output.split_once('\n') {
        Some((first, rest)) if first.strip_prefix("(lldb) ") == Some(command) => rest,
        _ => output,
    }
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
pub struct Config {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    /// Attach to this process instead of launching `program`.
    pub pid: Option<u64>,
    /// Terminal device that receives the program's stdio.
    pub tty: Option<String>,
    /// Where the sources are now: path prefixes in the debug info, and what to put in their place.
    pub map: Vec<(String, String)>,
    /// Load Rust formatters and panic breakpoints.
    pub rust: bool,
    /// Number of the colour theme (see `theme::NAMES`).
    pub theme: usize,
    pub backend: Backend,
}

impl Config {
    /// The path on this machine of a source file named in the debug info. LLDB does this for the frames of the
    /// stack by itself, but not for the positions of functions and breakpoints.
    fn local_path(&self, path: &str) -> String {
        let mapped = self.map.iter().find_map(|(from, to)| {
            let path = Path::new(path);
            // (A path that is in its new place already may still have the old prefix.)
            path.strip_prefix(from).ok().filter(|_| !path.starts_with(to)).map(|rest| Path::new(to).join(rest))
        });
        mapped.map_or(path.to_string(), |p| p.to_string_lossy().into_owned())
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Starting,
    /// Target loaded, waiting for the user to run it.
    Ready,
    Running,
    Stopped,
    Exited,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tab {
    Source,
    Vars,
    Watch,
    Stack,
    Threads,
    Breaks,
    Console,
    Memory,
}

impl Tab {
    pub const ALL: [Tab; 8] = [Tab::Source, Tab::Vars, Tab::Watch, Tab::Stack, Tab::Threads, Tab::Breaks, Tab::Console, Tab::Memory];

    /// The screen pane this tab lives in.
    pub fn pane(self) -> usize {
        match self {
            Tab::Source => 0,
            Tab::Vars | Tab::Watch => 1,
            Tab::Stack | Tab::Threads | Tab::Breaks => 2,
            Tab::Console | Tab::Memory => 3,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Source => "Source",
            Tab::Vars => "Variables",
            Tab::Watch => "Watch",
            Tab::Stack => "Stack",
            Tab::Threads => "Threads",
            Tab::Breaks => "Breakpoints",
            Tab::Console => "Console",
            Tab::Memory => "Memory",
        }
    }
}

pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<String>,
    /// Non-zero when the adapter serves this frame as a disassembly listing.
    pub sref: i64,
    pub line: usize,
}

impl Frame {
    /// Key of this frame's text in `App::files`.
    pub fn key(&self) -> Option<String> {
        if self.sref > 0 { Some(format!("asm:{}", self.sref)) } else { self.path.clone() }
    }
}

#[derive(Clone, Default)]
pub struct Var {
    pub name: String,
    pub value: String,
    pub ty: String,
    /// Handle for fetching children; 0 for leaves.
    pub vref: i64,
    /// Handle of the container this variable was listed from.
    pub parent: i64,
    pub depth: usize,
    /// Names from the root down, used to remember expansion across stops.
    pub path: String,
    pub open: bool,
    pub changed: bool,
    pub bad: bool,
    pub eval: String,
    pub mem: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum TreeId {
    Vars,
    Watch,
}

#[derive(Default)]
pub struct Tree {
    pub rows: Vec<Var>,
    pub list: ListState,
    open: HashSet<String>,
    /// Values at the previous stop and at this one, to highlight what changed.
    prev: HashMap<String, String>,
    cur: HashMap<String, String>,
    /// Identifies the stack frame the values belong to.
    scope: String,
}

impl Tree {
    pub fn sel(&self) -> usize {
        self.list.selected().unwrap_or(0).min(self.rows.len().saturating_sub(1))
    }

    fn track(&mut self, v: &mut Var) {
        let key = format!("{}|{}", self.scope, v.path);
        v.changed = self.prev.get(&key).is_some_and(|old| *old != v.value);
        self.cur.insert(key, v.value.clone());
    }

    fn child(&mut self, v: &Value, depth: usize, base: &str, parent: i64) -> Var {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let mut var = Var {
            name: s("name"),
            value: s("value"),
            ty: s("type"),
            vref: v["variablesReference"].as_i64().unwrap_or(0),
            parent,
            depth,
            path: format!("{base}/{}", s("name")),
            eval: s("evaluateName"),
            mem: s("memoryReference"),
            ..Var::default()
        };
        self.track(&mut var);
        var
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Cat {
    /// Program stdout.
    Out,
    /// Program stderr and errors.
    Err,
    /// Debugger messages.
    Dbg,
    /// Echo of a typed command.
    Cmd,
}

pub enum Ask {
    Console,
    Bp(BpKind, BpEdit),
    Watch,
    Set {
        parent: i64,
        name: String,
        /// Expression naming the variable, for when its value can only be assigned.
        eval: String,
    },
    Open,
    Search,
    Func,
    Mem,
    /// A line for the program's standard input.
    Input,
}

pub struct Prompt {
    pub ask: Ask,
    pub buf: String,
    /// Cursor position in characters.
    pub cur: usize,
}

type Reply = Box<dyn FnOnce(&mut App, Result<Value, String>)>;

pub struct App {
    pub cfg: Config,
    adapter: PathBuf,
    tx: Sender<Msg>,
    dap: Option<Dap>,
    session: u64,
    pending: HashMap<i64, Reply>,
    /// Bumped whenever previously fetched program state goes stale.
    epoch: u64,
    /// The adapter accepts breakpoints.
    live: bool,
    autorun: bool,
    /// A re-run was requested and not yet confirmed; the old process's dying words are to be ignored.
    restarting: bool,
    exit_code: Option<i64>,
    /// Where `main` starts, if known.
    entry: Option<(String, usize)>,
    /// LLDB is still looking for it, which takes seconds on a large program.
    pub locating: bool,

    pub state: State,
    pub status: String,
    /// One-off note shown in the hint bar until the next key press.
    pub msg: String,
    pub quit: bool,

    pub threads: Vec<(i64, String)>,
    pub thread: i64,
    pub thread_list: ListState,
    pub frames: Vec<Frame>,
    pub frame: usize,
    pub stack: ListState,

    pub files: HashMap<String, Vec<Line<'static>>>,
    /// Key of the shown file in `files`; empty when nothing is open.
    pub src: String,
    pub cursor: usize,
    pub top: usize,
    pub hscroll: u16,
    search: String,
    pub disasm: bool,
    pub hex: bool,

    pub bps: Vec<Bp>,
    pub excs: Vec<Exc>,
    /// Adapter id and label of each active exception breakpoint.
    exc_ids: Vec<(i64, String)>,
    /// LLDB's breakpoint list is being read; and whether it has to be read once more after that.
    bp_listing: bool,
    bp_stale: bool,
    /// Requests under way that create or delete breakpoints.
    bp_changes: usize,
    pub bp_list: ListState,

    pub vars: Tree,
    pub watch: Tree,
    pub watches: Vec<String>,

    pub console: Vec<(Cat, String)>,
    con_open: bool,
    /// Lines scrolled back from the end.
    pub con_scroll: usize,
    history: Vec<String>,
    hist_at: Option<usize>,

    pub mem_expr: String,
    mem_off: i64,
    pub mem_base: u64,
    pub mem: Vec<u8>,

    pub tabs: [Tab; 4],
    pub focus: usize,
    pub zoom: bool,
    pub help: bool,
    pub prompt: Option<Prompt>,
    // Geometry of the last drawn frame, for mouse hits and paging.
    pub areas: [Rect; 4],
    pub tab_hits: Vec<(Rect, Tab)>,
    pub gutter: u16,
    pub src_h: usize,
    pub mem_rows: usize,
}

fn parse_addr(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x").or(s.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

fn base64(s: &str) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// Byte offset of the `cur`-th character.
fn byte_at(buf: &str, cur: usize) -> usize {
    buf.char_indices().nth(cur).map_or(buf.len(), |(i, _)| i)
}

/// Quotes a path for the LLDB command line.
fn quoted(path: &str) -> String {
    format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
}

fn move_sel(list: &mut ListState, len: usize, d: isize) {
    let last = len.saturating_sub(1) as isize;
    list.select(Some((list.selected().unwrap_or(0) as isize).saturating_add(d).clamp(0, last) as usize));
}

impl App {
    pub fn new(cfg: Config, adapter: PathBuf, tx: Sender<Msg>, bps: Vec<Bp>) -> App {
        let mut vars = Tree::default();
        // The scope of local variables starts out open. The two adapters name it differently.
        vars.open.extend(["Local".to_string(), "Locals".to_string()]);
        App {
            cfg,
            adapter,
            tx,
            dap: None,
            session: 0,
            pending: HashMap::new(),
            epoch: 0,
            live: false,
            autorun: false,
            restarting: false,
            exit_code: None,
            entry: None,
            locating: false,
            state: State::Exited,
            status: String::new(),
            msg: String::new(),
            quit: false,
            threads: Vec::new(),
            thread: 0,
            thread_list: ListState::default(),
            frames: Vec::new(),
            frame: 0,
            stack: ListState::default(),
            files: HashMap::new(),
            src: String::new(),
            cursor: 0,
            top: 0,
            hscroll: 0,
            search: String::new(),
            disasm: false,
            hex: false,
            bps,
            excs: Vec::new(),
            exc_ids: Vec::new(),
            bp_listing: false,
            bp_stale: false,
            bp_changes: 0,
            bp_list: ListState::default(),
            vars,
            watch: Tree::default(),
            watches: Vec::new(),
            console: Vec::new(),
            con_open: false,
            con_scroll: 0,
            history: Vec::new(),
            hist_at: None,
            mem_expr: String::new(),
            mem_off: 0,
            mem_base: 0,
            mem: Vec::new(),
            tabs: [Tab::Source, Tab::Vars, Tab::Stack, Tab::Console],
            focus: 0,
            zoom: false,
            help: false,
            prompt: None,
            areas: [Rect::default(); 4],
            tab_hits: Vec::new(),
            gutter: 0,
            src_h: 0,
            mem_rows: 0,
        }
    }

    // ---- adapter plumbing -------------------------------------------------------------

    /// Sends a request; `reply` runs with the response. With `fresh`, the reply is dropped
    /// if the program state it asked about has changed in the meantime.
    fn req_res(&mut self, cmd: &str, args: Value, fresh: bool, reply: impl FnOnce(&mut App, Result<Value, String>) + 'static) {
        let epoch = self.epoch;
        if let Some(dap) = &mut self.dap {
            let seq = dap.request(cmd, args);
            self.pending.insert(
                seq,
                Box::new(move |app: &mut App, res: Result<Value, String>| {
                    if !fresh || app.epoch == epoch {
                        reply(app, res)
                    }
                }),
            );
        }
    }

    /// `req_res` for the common case where a failure is only worth a line in the console.
    fn req(&mut self, cmd: &str, args: Value, fresh: bool, reply: impl FnOnce(&mut App, Value) + 'static) {
        self.req_res(cmd, args, fresh, |app, res| match res {
            Ok(body) => reply(app, body),
            Err(e) => app.print(Cat::Err, &format!("{e}\n")),
        });
    }

    /// Runs an LLDB command without it showing in the console; `reply` gets what it printed.
    fn quiet(&mut self, command: &str, reply: impl FnOnce(&mut App, Result<String, String>) + 'static) {
        let (expression, context) = match self.cfg.backend {
            Backend::CodeLldb => (command.to_string(), "_command"),
            // The backtick makes lldb-dap take the line as a command, whatever variables of that name are in scope.
            Backend::LldbDap => (format!("`{command}"), "repl"),
        };
        let command = command.to_string();
        self.req_res("evaluate", json!({"expression": expression, "context": context}), false, move |app, res| {
            reply(app, res.map(|body| without_echo(body["result"].as_str().unwrap_or(""), &command).to_string()))
        });
    }

    /// Does what the debug adapter protocol has no request for (the operations are those of the adapter's
    /// `FrontendRequest`); `reply` gets the result.
    fn helper(&mut self, operation: Value, reply: impl FnOnce(&mut App, Result<Value, String>) + 'static) {
        match self.cfg.backend {
            Backend::CodeLldb => self.req_res("_frontend", operation, false, reply),
            Backend::LldbDap => {
                let command = format!("lldbf {}", hex(&operation.to_string()));
                self.quiet(&command, |app, res| reply(app, res.and_then(|out| serde_json::from_str(&out).map_err(|e| e.to_string()))));
            }
        }
    }

    /// Puts the breakpoints into a form another LLDB can take.
    fn make_bps_portable(&mut self) {
        // A new LLDB knows none of our breakpoints yet. What was made in the old one's console is carried
        // over as far as we can tell what it was: a function by name, a line by where it had resolved to.
        for b in &mut self.bps {
            (b.id, b.hits, b.verified) = (0, 0, false);
            let BpKind::Lldb(desc) = &b.kind else { continue };
            match (desc.strip_prefix("name = '").and_then(|d| d.split('\'').next()), &b.loc) {
                (Some(name), _) => b.kind = BpKind::Func(name.to_string()),
                (None, Some((path, line))) if desc.starts_with("file = ") => b.kind = BpKind::Line(path.clone(), *line),
                _ => {}
            }
        }
        let mut kept: Vec<BpKind> = Vec::new();
        self.bps.retain(|b| {
            !matches!(b.kind, BpKind::Lldb(_)) && !kept.contains(&b.kind) && {
                kept.push(b.kind.clone());
                true
            }
        });
    }

    /// Starts a debug session with a fresh adapter. With `run` the program starts right away,
    /// otherwise it waits in `Ready` so breakpoints can be placed first.
    pub fn start(&mut self, run: bool) {
        self.close_session();
        self.session += 1;
        self.autorun = run;
        self.forget_process();
        self.make_bps_portable();
        match Dap::spawn(&self.adapter, self.tx.clone(), self.session) {
            Ok(dap) => self.dap = Some(dap),
            Err(e) => {
                self.status = format!("cannot start {}: {e}", self.adapter.display());
                return;
            }
        }
        self.state = State::Starting;
        self.status = "starting".into();
        self.req(
            "initialize",
            json!({"clientID": "lldbf", "adapterID": "lldb", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                   "supportsVariableType": true, "supportsMemoryReferences": true, "supportsRunInTerminalRequest": true}),
            false,
            |app, body| app.merge_filters(&body["exceptionBreakpointFilters"]),
        );
        let (cmd, args) = self.launch_args();
        self.req_res(cmd, args, false, App::started);
    }

    /// The request that starts the program, and its arguments.
    fn launch_args(&self) -> (&'static str, Value) {
        let (cmd, mut args) = self.start_args();
        if !self.cfg.map.is_empty() {
            args["sourceMap"] = match self.cfg.backend {
                Backend::CodeLldb => self.cfg.map.iter().map(|(from, to)| (from.clone(), json!(to))).collect::<serde_json::Map<_, _>>().into(),
                Backend::LldbDap => json!(self.cfg.map),
            };
        }
        (cmd, args)
    }

    fn start_args(&self) -> (&'static str, Value) {
        let env: serde_json::Map<String, Value> = self.cfg.env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        match (self.cfg.backend, self.cfg.pid) {
            (Backend::CodeLldb, pid) => {
                // `_adapterSettings` must be present: it also makes LLDB auto-confirm prompts that would otherwise hang.
                let settings = self.settings();
                let langs = if self.cfg.rust { json!(["cpp", "rust"]) } else { json!(["cpp"]) };
                // "console" routes program output to us; a tty path hands the program a real terminal.
                let terminal = self.cfg.tty.as_deref().unwrap_or("console");
                match pid {
                    Some(pid) => ("attach", json!({"pid": pid, "stopOnEntry": true, "sourceLanguages": langs, "_adapterSettings": settings})),
                    None => (
                        "launch",
                        json!({"program": self.cfg.program, "args": self.cfg.args, "cwd": self.cfg.cwd, "env": env, "terminal": terminal, "sourceLanguages": langs, "_adapterSettings": settings}),
                    ),
                }
            }
            (Backend::LldbDap, pid) => {
                // A terminal of its own for the program: LLDB opens it for each of the standard streams.
                let streams = ["input", "output", "error"];
                let init: Vec<String> = self.cfg.tty.iter().flat_map(|tty| streams.map(|s| format!("settings set target.{s}-path {tty}"))).collect();
                match pid {
                    Some(pid) => ("attach", json!({"pid": pid, "stopOnEntry": true, "initCommands": init})),
                    None => ("launch", json!({"program": self.cfg.program, "args": self.cfg.args, "cwd": self.cfg.cwd, "env": env, "initCommands": init})),
                }
            }
        }
    }

    /// Reply to the request that starts the program.
    fn started(&mut self, res: Result<Value, String>) {
        self.restarting = false;
        if let Err(e) = res {
            self.print(Cat::Err, &format!("{e}\n"));
            self.fail(format!("failed to start: {e}"));
        }
    }

    /// Runs the program again. With CodeLLDB the LLDB session stays, and with it every breakpoint, also the
    /// ones made in its console; LLDB re-reads the executable if it was rebuilt meanwhile.
    fn restart(&mut self) {
        match self.state {
            State::Ready => return self.run(),
            // Attaching again, or recovering from a dead adapter, takes a new session. So does lldb-dap,
            // which stops reporting what the program does once a program has exited under it.
            _ if !self.live || self.cfg.pid.is_some() || self.cfg.backend == Backend::LldbDap => return self.start(true),
            _ => {}
        }
        self.forget_process();
        // Addresses and watched memory belonged to the old process.
        for set in [BpKind::Addr(String::new()), BpKind::Data(String::new(), String::new())] {
            let before = self.bps.len();
            self.bps.retain(|b| std::mem::discriminant(&b.kind) != std::mem::discriminant(&set));
            if self.bps.len() != before {
                self.sync(&set);
            }
        }
        self.state = State::Running;
        self.status = "running".into();
        self.restarting = true;
        let args = self.launch_args().1;
        self.req_res("restart", json!({"arguments": args}), false, App::started);
    }

    /// Drops everything that described the process which is gone, and re-reads the sources (they may have been rebuilt).
    fn forget_process(&mut self) {
        self.epoch += 1;
        self.exit_code = None;
        self.frames.clear();
        self.threads.clear();
        self.vars.rows.clear();
        self.mem.clear();
        self.files.clear();
        if self.src.starts_with("asm:") {
            self.src.clear();
        } else if !self.src.is_empty() {
            let key = self.src.clone();
            self.goto(&key, self.cursor + 1);
        }
    }

    fn settings(&self) -> Value {
        json!({"showDisassembly": if self.disasm { "always" } else { "auto" }})
    }

    fn close_session(&mut self) {
        self.live = false;
        self.epoch += 1;
        self.pending.clear();
        (self.bp_listing, self.bp_stale, self.bp_changes, self.restarting, self.locating) = (false, false, 0, false, false);
        if let Some(dap) = self.dap.take() {
            // Kill what we launched, detach from what we attached to. CodeLLDB starts the program only when
            // told to run it: before that there is nothing to clean up, and it would wait for the launch forever.
            // lldb-dap has the program started, and held at its first instruction, as soon as it is loaded.
            let started = self.cfg.backend == Backend::LldbDap || matches!(self.state, State::Running | State::Stopped);
            dap.shutdown(started.then_some(self.cfg.pid.is_none()));
        }
    }

    /// The session itself is lost: the program could not be started, or the adapter died.
    fn fail(&mut self, status: String) {
        self.close_session();
        self.finished(status);
    }

    /// The program is gone. The LLDB session, if it is still there, stays usable: its console, its breakpoints.
    fn finished(&mut self, status: String) {
        self.epoch += 1;
        self.frames.clear();
        self.threads.clear();
        self.vars.rows.clear();
        self.mem.clear();
        self.state = State::Exited;
        self.status = status;
        self.eval_watches();
    }

    pub fn shutdown(&mut self) {
        self.close_session();
    }

    /// Nothing is awaiting a reply, other than the launch itself, which is answered only once the program runs.
    #[cfg(test)]
    pub fn idle(&self) -> bool {
        self.pending.len() <= usize::from(self.state == State::Ready)
    }

    /// The program runs, or there are answers to come about where it has stopped.
    pub fn is_busy(&self) -> bool {
        self.state == State::Running || !self.pending.is_empty()
    }

    pub fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Input(Event::Key(k)) => self.on_key(k),
            Msg::Input(Event::Mouse(m)) => self.on_mouse(m),
            Msg::Input(_) => {}
            Msg::Dap(s, m) if s == self.session => self.on_dap(m),
            Msg::Closed(s) if s == self.session && self.dap.is_some() => self.fail("debug adapter exited".into()),
            Msg::Hangup => self.quit = true,
            _ => {}
        }
    }

    fn on_dap(&mut self, mut m: Value) {
        match m["type"].as_str() {
            Some("response") => {
                let Some(reply) = m["request_seq"].as_i64().and_then(|s| self.pending.remove(&s)) else { return };
                let res = if m["success"] == true {
                    Ok(m["body"].take())
                } else {
                    Err(m["message"].as_str().or(m["body"]["error"]["format"].as_str()).unwrap_or("request failed").to_string())
                };
                reply(self, res);
            }
            Some("event") => {
                let body = m["body"].take();
                self.on_event(m["event"].as_str().unwrap_or(""), &body);
            }
            Some("request") => {
                if let Some(dap) = &mut self.dap {
                    dap.refuse(&m);
                }
            }
            _ => {}
        }
    }

    fn on_event(&mut self, event: &str, body: &Value) {
        match event {
            "initialized" => {
                self.live = true;
                let load = format!("script exec(bytes.fromhex('{}').decode())", hex(HELPER));
                // `c`, `n` and `s` mean the same typed into LLDB's command line as they do as keys; the alias makes `o` do so too.
                let mut setup = vec!["command alias o finish"];
                if self.cfg.backend == Backend::LldbDap {
                    setup.extend([load.as_str(), "command script add -f lldbf_command lldbf"]);
                }
                match self.cfg.backend {
                    // LLDB has no Rust plugin of its own and would warn, at the first stop, that inspecting variables will
                    // be limited. CodeLLDB loads the Rust toolchain's formatters instead, so that is not true here.
                    Backend::CodeLldb if self.cfg.rust => setup.push("settings set target.process.unsupported-language-warnings false"),
                    _ => {}
                }
                for command in setup {
                    self.quiet(command, |_, _| {});
                }
                self.send_all_bps();
                if self.cfg.pid.is_some() || self.autorun {
                    self.run();
                } else {
                    self.state = State::Ready;
                    self.status = "press c to run".into();
                    self.find_entry();
                }
            }
            "capabilities" => self.merge_filters(&body["capabilities"]["exceptionBreakpointFilters"]),
            "output" => {
                let cat = match body["category"].as_str() {
                    Some("stdout") => Cat::Out,
                    Some("stderr") => Cat::Err,
                    Some("telemetry") => return,
                    _ => Cat::Dbg,
                };
                self.print(cat, body["output"].as_str().unwrap_or(""));
            }
            "stopped" => {
                // An empty reason is the adapter asking us to re-read everything (e.g. after a settings change).
                let refresh = body["reason"] == "";
                // That only makes sense while we take the program to be stopped; it may have been sent off again since.
                if refresh && self.state != State::Stopped {
                    return;
                }
                self.state = State::Stopped;
                self.epoch += 1;
                // A crash, panic or throw: what matters is where our own code was, not the runtime's internals.
                let thrown = body["hitBreakpointIds"][0].as_i64().and_then(|id| self.exc_ids.iter().find(|e| e.0 == id)).map(|e| e.1.clone());
                let crash = body["reason"] == "exception" || thrown.is_some();
                if !refresh {
                    self.status = thrown.as_deref().or(body["description"].as_str()).or(body["reason"].as_str()).unwrap_or("stopped").to_string();
                    for t in [&mut self.vars, &mut self.watch] {
                        t.prev = std::mem::take(&mut t.cur);
                    }
                }
                if let Some(t) = body["threadId"].as_i64() {
                    self.thread = t;
                }
                self.load_threads();
                self.load_stack(refresh.then_some(self.frame), crash);
                // Hit counts changed, and a one-shot breakpoint may have gone.
                self.refresh_bps();
            }
            "continued" => {
                self.state = State::Running;
                self.status = "running".into();
                self.epoch += 1;
            }
            // While a re-run is being set up these would be about the process we just killed.
            "exited" if !self.restarting => self.exit_code = body["exitCode"].as_i64(),
            "terminated" if !self.restarting => self.finished(self.exit_code.map_or("terminated".into(), |c| format!("exited with code {c}"))),
            // (lldb-dap sends these after every command it runs, ours included: reading the list then would never end.
            // For it the list is read at each stop and after each change, which covers the same ground.)
            "breakpoint" if self.cfg.backend == Backend::CodeLldb => self.refresh_bps(),
            _ => {}
        }
    }

    fn merge_filters(&mut self, filters: &Value) {
        let Some(list) = filters.as_array() else { return };
        self.excs = list
            .iter()
            .map(|f| {
                let filter = f["filter"].as_str().unwrap_or("").to_string();
                let on = self.excs.iter().find(|e| e.filter == filter).map_or(f["default"] == true, |e| e.on);
                Exc { label: f["label"].as_str().unwrap_or(&filter).to_string(), filter, on }
            })
            .collect();
    }

    /// Asks LLDB where `main` is, to have something to show before the program runs.
    fn find_entry(&mut self) {
        self.locating = true;
        self.helper(json!({"op": "main"}), |app, res| {
            app.locating = false;
            if let Err(e) = &res {
                app.print(Cat::Err, &format!("could not look up main: {e}\n"));
            }
            let found = res.ok().and_then(|at| Some((app.cfg.local_path(at["file"].as_str()?), at["line"].as_u64()? as usize)));
            if let Some((path, line)) = &found
                && app.src.is_empty()
            {
                app.goto(path, *line);
            }
            app.entry = found;
        });
    }

    // ---- console ----------------------------------------------------------------------

    pub fn print(&mut self, cat: Cat, text: &str) {
        for part in text.split_inclusive('\n') {
            // Escape sequences and control characters would corrupt the screen.
            let mut line = String::new();
            let mut chars = part.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\x1b' => drop(chars.by_ref().find(|c| c.is_ascii_alphabetic())),
                    '\t' => line.push_str("    "),
                    c if !c.is_control() => line.push(c),
                    _ => {}
                }
            }
            match self.console.last_mut() {
                Some((c, last)) if self.con_open && *c == cat => last.push_str(&line),
                _ => self.console.push((cat, line)),
            }
            self.con_open = !part.ends_with('\n');
        }
        if self.console.len() > 10_000 {
            self.console.drain(..2_000);
        }
    }

    /// Runs an LLDB command line. Its output arrives as `output` events or with the reply, depending on the adapter.
    fn command(&mut self, text: String) {
        self.print(Cat::Cmd, &format!("(lldb) {text}\n"));
        self.con_scroll = 0;
        let frame = self.frame_id();
        // lldb-dap would evaluate a line that happens to name a variable (`n`, say) instead of running it.
        let expression = if self.cfg.backend == Backend::LldbDap { format!("`{text}") } else { text.clone() };
        self.req_res("evaluate", json!({"expression": expression, "frameId": frame, "context": "repl"}), false, move |app, res| {
            match res {
                Ok(b) => {
                    if let Some(r) = b["result"].as_str().map(|r| without_echo(r, &text)).filter(|r| !r.is_empty()) {
                        app.print(Cat::Dbg, &format!("{r}\n"));
                    }
                }
                Err(e) => app.print(Cat::Err, &format!("{e}\n")),
            }
            // The command may have changed anything: variables, the selected frame, the pc, breakpoints.
            app.reload();
            app.refresh_bps();
        });
    }

    fn complete(&mut self) {
        let Some(p) = &self.prompt else { return };
        let (text, col, frame) = (p.buf.clone(), p.cur, self.frame_id());
        self.req_res("completions", json!({"text": text, "column": col + 1, "frameId": frame}), false, move |app, res| {
            let Ok(body) = res else { return };
            let targets: Vec<&Value> = body["targets"].as_array().into_iter().flatten().collect();
            let Some(p) = app.prompt.as_mut().filter(|p| p.buf == text && !targets.is_empty()) else { return };
            // All candidates replace the same span, so their common prefix can be typed in for the user.
            let texts: Vec<&str> = targets.iter().map(|t| t["text"].as_str().or(t["label"].as_str()).unwrap_or("")).collect();
            let mut common = texts[0].to_string();
            for t in &texts {
                while !t.starts_with(&common) {
                    common.pop();
                }
            }
            // Where the candidates go: as the adapter says, or else in place of the word the cursor is in.
            let word = p.buf.chars().take(col).collect::<Vec<_>>().iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i + 1);
            let (start, len) = match targets[0]["start"].as_u64() {
                Some(start) => ((start as usize).min(col), targets[0]["length"].as_u64().unwrap_or(0) as usize),
                None => (word, col - word),
            };
            if common.chars().count() >= len {
                if targets.len() == 1 {
                    common.push(' ');
                }
                p.buf.replace_range(byte_at(&p.buf, start)..byte_at(&p.buf, start + len), &common);
                p.cur = start + common.chars().count();
            }
            if targets.len() > 1 {
                // (Without the descriptions lldb-dap appends to its labels.)
                let labels: Vec<&str> = targets.iter().map(|t| t["label"].as_str().unwrap_or("").split(" -- ").next().unwrap_or("")).collect();
                app.print(Cat::Dbg, &format!("{}\n", labels.join("  ")));
            }
        });
    }

    // ---- execution --------------------------------------------------------------------

    fn frame_id(&self) -> Option<i64> {
        self.frames.get(self.frame).filter(|_| self.state == State::Stopped).map(|f| f.id)
    }

    fn run(&mut self) {
        self.state = State::Running;
        self.status = "running".into();
        self.req("configurationDone", json!({}), false, |_, _| {});
    }

    /// `cmd` is one of the DAP requests continue, next, stepIn, stepOut.
    fn go(&mut self, cmd: &str) {
        match self.state {
            State::Stopped => {
                // What we are still fetching about this stop is void now; the adapter cancels it, and we ignore the replies.
                self.epoch += 1;
                self.state = State::Running;
                self.status = "running".into();
                let mut args = json!({"threadId": self.thread});
                // Looking at instructions, a step is one instruction.
                if matches!(cmd, "next" | "stepIn") && self.frames.get(self.frame).is_some_and(|f| f.sref > 0) {
                    args["granularity"] = json!("instruction");
                }
                self.req_res(cmd, args, false, |app, res| {
                    // Refused: we are still where we were.
                    if let Err(e) = res {
                        app.print(Cat::Err, &format!("{e}\n"));
                        app.state = State::Stopped;
                        app.reload();
                    }
                });
            }
            State::Ready if cmd == "continue" => self.run(),
            // Stepping into a program that has not started means: run to main. Stopping before the
            // prologue keeps us on main's own line even when its first statement is inlined library code.
            State::Ready => match self.entry.clone() {
                Some((path, line)) => self.run_to(&format!("--skip-prologue false --file {} --line {line}", quoted(&path))),
                None => self.run(),
            },
            State::Exited if cmd == "continue" => self.restart(),
            State::Exited => self.msg = "program is not running; press R to restart".into(),
            State::Running => self.msg = "program is running; press p to pause".into(),
            State::Starting => self.msg = "still loading the program".into(),
        }
    }

    /// Continues until the location given as `breakpoint set` arguments.
    fn run_to(&mut self, location: &str) {
        if !matches!(self.state, State::Ready | State::Stopped) {
            self.msg = "program is not stopped".into();
            return;
        }
        // Resume only once the breakpoint exists: CodeLLDB cancels evaluations still queued when told to continue.
        self.quiet(&format!("breakpoint set --one-shot true {location}"), |app, res| match res {
            Ok(_) => app.go("continue"),
            Err(e) => app.print(Cat::Err, &format!("{e}\n")),
        });
    }

    fn pause(&mut self) {
        if self.state == State::Running {
            self.req("pause", json!({"threadId": self.thread}), false, |_, _| {});
        } else {
            self.msg = "program is not running".into();
        }
    }

    fn load_threads(&mut self) {
        self.req("threads", json!({}), false, |app, body| {
            app.threads = body["threads"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| (t["id"].as_i64().unwrap_or(0), t["name"].as_str().unwrap_or("").to_string()))
                .collect();
            app.thread_list.select(app.threads.iter().position(|t| t.0 == app.thread));
        });
    }

    /// Fetches the stack of the current thread, then selects frame `keep`, or else the innermost
    /// frame that has source on this machine (with `own_code`: source below the working directory).
    fn load_stack(&mut self, keep: Option<usize>, own_code: bool) {
        self.req("stackTrace", json!({"threadId": self.thread, "startFrame": 0, "levels": 200}), true, move |app, body| {
            app.frames = body["stackFrames"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| Frame {
                    id: f["id"].as_i64().unwrap_or(0),
                    name: f["name"].as_str().unwrap_or("?").to_string(),
                    path: f["source"]["path"].as_str().map(str::to_string),
                    sref: f["source"]["sourceReference"].as_i64().unwrap_or(0),
                    line: f["line"].as_u64().unwrap_or(0) as usize,
                })
                .collect();
            let with_source = |f: &Frame| f.sref == 0 && f.path.as_deref().is_some_and(|p| Path::new(p).exists());
            let own = |f: &Frame| with_source(f) && f.path.as_deref().is_some_and(|p| Path::new(p).starts_with(&app.cfg.cwd));
            let pick = keep
                .filter(|&i| i < app.frames.len())
                .or_else(|| app.frames.iter().position(own).filter(|_| own_code))
                .or_else(|| app.frames.iter().position(with_source))
                .unwrap_or(0);
            app.select_frame(pick);
        });
    }

    /// Re-reads the program state after something may have changed it behind our back.
    fn reload(&mut self) {
        if self.state == State::Stopped {
            self.load_threads();
            self.load_stack(Some(self.frame), false);
        }
    }

    fn select_frame(&mut self, i: usize) {
        self.epoch += 1;
        self.frame = i;
        self.stack.select(Some(i));
        let Some(f) = self.frames.get(i) else { return };
        let (line, sref, id) = (f.line, f.sref, f.id);
        // Function name plus stack depth: stable while stepping inside one call.
        let scope = format!("{}#{}", f.name, self.frames.len() - i);
        self.watch.scope = scope.clone();
        if self.disasm && self.cfg.backend == Backend::LldbDap && sref == 0 {
            // CodeLLDB hands out frames with a listing as their source; for lldb-dap we make them ourselves,
            // since only LLVM 21 and later can be told to. The function's address identifies the listing.
            let epoch = self.epoch;
            self.helper(json!({"op": "disassembly", "thread": self.thread, "frame": i}), move |app, res| {
                let Some(at) = res.ok().filter(|_| app.epoch == epoch) else { return };
                let (Some(f), Some(start)) = (app.frames.get_mut(i), at["start"].as_i64()) else { return };
                (f.sref, f.line) = (start, at["line"].as_u64().unwrap_or(0) as usize);
                let (key, line) = (format!("asm:{start}"), f.line);
                app.files.insert(key.clone(), highlight::highlight(at["text"].as_str().unwrap_or(""), &key));
                app.goto(&key, line);
            });
        } else if let Some(key) = f.key() {
            if sref > 0 && !self.files.contains_key(&key) {
                self.req("source", json!({"sourceReference": sref, "source": {"sourceReference": sref}}), true, move |app, body| {
                    app.files.insert(key.clone(), highlight::highlight(body["content"].as_str().unwrap_or(""), &key));
                    app.goto(&key, line);
                });
            } else {
                self.goto(&key, line);
            }
        }
        self.req("scopes", json!({"frameId": id}), true, move |app, body| {
            let t = &mut app.vars;
            t.scope = scope;
            t.rows = body["scopes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| {
                    let name = s["name"].as_str().unwrap_or("").to_string();
                    Var { path: name.clone(), name, vref: s["variablesReference"].as_i64().unwrap_or(0), ..Var::default() }
                })
                .collect();
            let reopen: Vec<i64> = t.rows.iter().filter(|r| t.open.contains(&r.path)).map(|r| r.vref).collect();
            for vref in reopen {
                app.expand(TreeId::Vars, vref);
            }
        });
        self.eval_watches();
        self.load_mem();
    }

    // ---- variables and watches --------------------------------------------------------

    fn tree(&mut self, id: TreeId) -> &mut Tree {
        match id {
            TreeId::Vars => &mut self.vars,
            TreeId::Watch => &mut self.watch,
        }
    }

    fn expand(&mut self, id: TreeId, vref: i64) {
        self.req("variables", json!({"variablesReference": vref}), true, move |app, body| {
            let t = app.tree(id);
            let Some(at) = t.rows.iter().position(|r| r.vref == vref && !r.open) else { return };
            t.rows[at].open = true;
            let (depth, base) = (t.rows[at].depth + 1, t.rows[at].path.clone());
            let kids: Vec<Var> = body["variables"].as_array().into_iter().flatten().map(|v| t.child(v, depth, &base, vref)).collect();
            let reopen: Vec<i64> = kids.iter().filter(|k| k.vref > 0 && t.open.contains(&k.path)).map(|k| k.vref).collect();
            t.rows.splice(at + 1..at + 1, kids);
            for vref in reopen {
                app.expand(id, vref);
            }
        });
    }

    /// Opens or closes the selected row; `want` forces one direction.
    fn toggle(&mut self, id: TreeId, want: Option<bool>) {
        let t = self.tree(id);
        let at = t.sel();
        let Some(row) = t.rows.get(at) else { return };
        let (open, vref, depth, path) = (row.open, row.vref, row.depth, row.path.clone());
        if want == Some(open) || vref == 0 {
            // "Close" on a leaf or an already closed row walks up to its parent instead.
            if want == Some(false)
                && let Some(parent) = t.rows[..at].iter().rposition(|r| r.depth < depth)
            {
                t.list.select(Some(parent));
            }
        } else if open {
            let end = t.rows[at + 1..].iter().position(|r| r.depth <= depth).map_or(t.rows.len(), |n| at + 1 + n);
            t.rows.drain(at + 1..end);
            t.rows[at].open = false;
            t.open.remove(&path);
        } else {
            t.open.insert(path);
            self.expand(id, vref);
        }
    }

    fn eval_watches(&mut self) {
        let frame = self.frame_id();
        self.watch.rows = self.watches.iter().map(|e| Var { name: e.clone(), path: e.clone(), ..Var::default() }).collect();
        if self.state != State::Stopped {
            return;
        }
        for expr in self.watches.clone() {
            self.req_res("evaluate", json!({"expression": expr, "frameId": frame, "context": "watch"}), true, move |app, res| {
                let t = &mut app.watch;
                let Some(at) = t.rows.iter().position(|r| r.depth == 0 && r.name == expr) else { return };
                let mut row = t.rows[at].clone();
                match res {
                    Ok(b) => {
                        let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
                        row = Var {
                            value: s("result"),
                            ty: s("type"),
                            mem: s("memoryReference"),
                            vref: b["variablesReference"].as_i64().unwrap_or(0),
                            eval: expr.clone(),
                            ..row
                        };
                        t.track(&mut row);
                    }
                    Err(e) => row = Var { value: e, bad: true, ..row },
                }
                let reopen = row.vref > 0 && t.open.contains(&row.path);
                let vref = row.vref;
                t.rows[at] = row;
                if reopen {
                    app.expand(TreeId::Watch, vref);
                }
            });
        }
    }

    // ---- memory -----------------------------------------------------------------------

    fn load_mem(&mut self) {
        if self.mem_expr.is_empty() || self.state != State::Stopped {
            return;
        }
        let frame = self.frame_id();
        self.req_res("evaluate", json!({"expression": self.mem_expr, "frameId": frame, "context": "watch"}), true, |app, res| {
            // Pointers and variables come with a memory reference; plain numbers are taken as the address.
            let addr = res.as_ref().ok().and_then(|b| b["memoryReference"].as_str().or(b["result"].as_str())).and_then(parse_addr);
            let Some(addr) = addr else {
                app.mem.clear();
                app.msg = format!("memory: {} is not an address", app.mem_expr);
                return;
            };
            let addr = addr.wrapping_add_signed(app.mem_off);
            let count = app.mem_rows.max(8) * 16;
            app.req_res("readMemory", json!({"memoryReference": format!("0x{addr:X}"), "count": count}), true, move |app, res| match res {
                Ok(b) => {
                    app.mem_base = b["address"].as_str().and_then(parse_addr).unwrap_or(addr);
                    app.mem = base64(b["data"].as_str().unwrap_or(""));
                }
                Err(e) => {
                    app.mem.clear();
                    app.msg = format!("memory: {e}");
                }
            });
        });
    }

    // ---- breakpoints ------------------------------------------------------------------

    /// Address at the start of a disassembly line.
    fn asm_addr(&self, line: usize) -> Option<String> {
        let text = self.lines().get(line)?.to_string();
        let addr = text.split_once(':')?.0.trim();
        let addr = u64::from_str_radix(addr.strip_prefix("0x").unwrap_or(addr), 16).ok()?;
        Some(format!("0x{addr:X}"))
    }

    /// The breakpoint a source or disassembly line would carry.
    pub fn line_bp(&self, line: usize) -> Option<BpKind> {
        if self.src.starts_with("asm:") {
            self.asm_addr(line).map(BpKind::Addr)
        } else {
            (!self.src.is_empty()).then(|| BpKind::Line(self.src.clone(), line + 1))
        }
    }

    /// `breakpoint set` arguments for the cursor line.
    fn cursor_location(&self) -> Option<String> {
        Some(match self.line_bp(self.cursor)? {
            BpKind::Line(path, line) => format!("--file {} --line {line}", quoted(&path)),
            BpKind::Addr(addr) => format!("--address {addr}"),
            _ => return None,
        })
    }

    // ---- source view ------------------------------------------------------------------

    pub fn lines(&self) -> &[Line<'static>] {
        self.files.get(&self.src).map_or(&[], Vec::as_slice)
    }

    /// Shows `key` (a path or a loaded `asm:` listing) with the cursor on 1-based `line`.
    fn goto(&mut self, key: &str, line: usize) {
        if !self.files.contains_key(key) {
            let text = std::fs::read(key).map(|b| String::from_utf8_lossy(&b).into_owned());
            if text.is_err() {
                self.msg = format!("cannot read {key}");
            }
            self.files.insert(key.to_string(), highlight::highlight(&text.unwrap_or_default(), key));
        }
        if self.src != key {
            self.src = key.to_string();
            self.hscroll = 0;
            self.top = usize::MAX; // force centring below
        }
        self.cursor = line.saturating_sub(1).min(self.lines().len().saturating_sub(1));
        let h = self.src_h.max(1);
        // Keep the view still while stepping within it; recentre only when the line is out of sight.
        if self.cursor < self.top || self.cursor >= self.top.saturating_add(h) {
            self.top = self.cursor.saturating_sub(h / 2);
        }
        self.reveal();
    }

    /// Scrolls just enough to keep the cursor (and a little context) visible.
    fn reveal(&mut self) {
        let h = self.src_h.max(1);
        let margin = if h > 8 { 2 } else { 0 };
        self.top = self.top.clamp((self.cursor + margin + 1).saturating_sub(h), self.cursor.saturating_sub(margin));
    }

    /// `path`, `path:line` or `line`.
    fn open(&mut self, spec: &str) {
        let (path, line) = match spec.rsplit_once(':') {
            Some((p, l)) if l.parse::<usize>().is_ok() => (p, l.parse().ok()),
            _ if spec.parse::<usize>().is_ok() => ("", spec.parse().ok()),
            _ => (spec, None),
        };
        if path.is_empty() {
            let key = self.src.clone();
            if !key.is_empty() {
                self.goto(&key, line.unwrap_or(1));
            }
            return;
        }
        match std::fs::canonicalize(path) {
            Ok(p) => self.goto(&p.to_string_lossy(), line.unwrap_or(1)),
            Err(e) => self.msg = format!("{path}: {e}"),
        }
    }

    fn find_next(&mut self) {
        let n = self.lines().len();
        let hit = (1..=n).map(|d| (self.cursor + d) % n).find(|&i| self.lines()[i].to_string().contains(&self.search));
        match hit {
            Some(i) if !self.search.is_empty() => {
                self.cursor = i;
                self.reveal();
            }
            _ => self.msg = format!("not found: {}", self.search),
        }
    }

    // ---- input ------------------------------------------------------------------------

    pub fn tab(&self) -> Tab {
        self.tabs[self.focus]
    }

    fn show(&mut self, tab: Tab) {
        self.tabs[tab.pane()] = tab;
        self.focus = tab.pane();
    }

    fn ask(&mut self, ask: Ask, initial: &str) {
        self.prompt = Some(Prompt { ask, buf: initial.to_string(), cur: initial.chars().count() });
    }

    fn submit(&mut self, ask: Ask, text: String) {
        match ask {
            Ask::Console => {
                // Like in lldb, an empty line repeats the previous command.
                let Some(text) = Some(text).filter(|t| !t.is_empty()).or_else(|| self.history.last().cloned()) else { return };
                if self.history.last() != Some(&text) {
                    self.history.push(text.clone());
                }
                // Quitting LLDB means quitting us; the adapter must not be told to exit under our feet.
                if matches!(text.as_str(), "q" | "quit" | "exit") {
                    self.quit = true;
                    return;
                }
                self.command(text);
            }
            Ask::Bp(kind, edit) => self.edit_bp(&kind, edit, text),
            Ask::Watch => {
                if !text.is_empty() && !self.watches.contains(&text) {
                    self.watches.push(text);
                    self.eval_watches();
                }
                self.show(Tab::Watch);
            }
            Ask::Set { parent, name, eval } => {
                let value = text.clone();
                self.req_res("setVariable", json!({"variablesReference": parent, "name": name, "value": text}), false, move |app, res| match res {
                    Ok(_) => app.reload(),
                    // Values of some languages (Swift's) cannot be written like that, but they can be assigned to.
                    Err(_) if !eval.is_empty() => app.quiet(&format!("expression {eval} = {value}"), |app, res| {
                        if let Some(problem) = res.as_ref().err().or(res.as_ref().ok().filter(|out| out.contains("error:"))) {
                            app.print(Cat::Err, &format!("{}\n", problem.trim_end()));
                        }
                        app.reload();
                    }),
                    Err(e) => app.print(Cat::Err, &format!("{e}\n")),
                });
            }
            Ask::Open => self.open(&text),
            Ask::Search => {
                if !text.is_empty() {
                    self.search = text;
                }
                self.find_next();
            }
            Ask::Func => {
                if !text.is_empty() {
                    self.toggle_bp(BpKind::Func(text));
                    self.show(Tab::Breaks);
                }
            }
            Ask::Input => {
                // Without a terminal of its own the program's stdin is a pty held by LLDB, which the helper writes to.
                self.helper(json!({"op": "stdin", "text": text + "\n"}), |_, _| {});
            }
            Ask::Mem => {
                self.mem_expr = text;
                self.mem_off = 0;
                self.mem.clear();
                self.load_mem();
            }
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        self.msg.clear();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // Run control works everywhere, also while typing a command.
        match k.code {
            KeyCode::F(5) => return self.go("continue"),
            KeyCode::F(10) => return self.go("next"),
            KeyCode::F(11) if k.modifiers.contains(KeyModifiers::SHIFT) => return self.go("stepOut"),
            KeyCode::F(11) => return self.go("stepIn"),
            KeyCode::F(12) => return self.go("stepOut"),
            KeyCode::F(9) => return self.toggle_line(self.cursor),
            KeyCode::Char('c') if ctrl => {
                return match (self.state, self.prompt.is_some()) {
                    (State::Running, _) => self.pause(),
                    (_, true) => self.prompt = None,
                    _ => self.msg = "press q to quit".into(),
                };
            }
            _ => {}
        }
        if self.prompt.is_some() {
            return self.prompt_key(k, ctrl);
        }
        if self.help {
            self.help = false;
            return;
        }
        if self.pane_key(k, ctrl) {
            return;
        }
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('c') => self.go("continue"),
            KeyCode::Char('n') => self.go("next"),
            KeyCode::Char('s') => self.go("stepIn"),
            KeyCode::Char('o') => self.go("stepOut"),
            KeyCode::Char('p') => self.pause(),
            KeyCode::Char('R') => self.restart(),
            KeyCode::Char('D') => {
                self.disasm = !self.disasm;
                match self.cfg.backend {
                    // When stopped, the adapter answers with a refresh `stopped` event.
                    Backend::CodeLldb => self.req("_adapterSettings", self.settings(), false, |_, _| {}),
                    // Here `select_frame` sees to it.
                    Backend::LldbDap => self.reload(),
                }
            }
            // Done on our side: the adapter's own hex mode cannot be switched off again for values it has already shown.
            KeyCode::Char('x') => self.hex = !self.hex,
            KeyCode::Char('w') => {
                let initial =
                    if self.tab() == Tab::Vars { self.vars.rows.get(self.vars.sel()).map_or(String::new(), |v| v.eval.clone()) } else { String::new() };
                self.ask(Ask::Watch, &initial);
            }
            KeyCode::Char('F') => self.ask(Ask::Func, ""),
            KeyCode::Char('I') if self.cfg.tty.is_some() || self.cfg.pid.is_some() => self.msg = "the program reads its input from its own terminal".into(),
            KeyCode::Char('I') if !matches!(self.state, State::Running | State::Stopped) => self.msg = "program is not running".into(),
            KeyCode::Char('I') => self.ask(Ask::Input, ""),
            KeyCode::Char(':') => {
                self.show(Tab::Console);
                self.ask(Ask::Console, "");
            }
            KeyCode::Char('z') => self.zoom = !self.zoom,
            KeyCode::Esc => self.zoom = false,
            KeyCode::Tab => self.focus = (self.focus + 1) % 4,
            KeyCode::BackTab => self.focus = (self.focus + 3) % 4,
            KeyCode::Char(c @ '1'..='8') => self.show(Tab::ALL[c as usize - '1' as usize]),
            _ => {}
        }
    }

    fn prompt_key(&mut self, k: KeyEvent, ctrl: bool) {
        let Some(p) = self.prompt.as_mut() else { return };
        let console = matches!(p.ask, Ask::Console);
        let len = p.buf.chars().count();
        match k.code {
            KeyCode::Esc => self.prompt = None,
            KeyCode::Enter => {
                let text = p.buf.trim().to_string();
                if console {
                    // The command line stays open for the next command.
                    p.buf.clear();
                    p.cur = 0;
                    self.hist_at = None;
                    self.submit(Ask::Console, text);
                } else if let Some(p) = self.prompt.take() {
                    self.submit(p.ask, text);
                }
            }
            KeyCode::Tab if console => self.complete(),
            KeyCode::Up | KeyCode::Down if console => {
                let n = self.history.len();
                let at = match (k.code, self.hist_at) {
                    (KeyCode::Up, at) => (n > 0).then(|| at.unwrap_or(n).saturating_sub(1)),
                    (_, Some(at)) if at + 1 < n => Some(at + 1),
                    _ => None,
                };
                self.hist_at = at;
                p.buf = at.map_or(String::new(), |i| self.history[i].clone());
                p.cur = p.buf.chars().count();
            }
            KeyCode::Left => p.cur = p.cur.saturating_sub(1),
            KeyCode::Right => p.cur = (p.cur + 1).min(len),
            KeyCode::Home => p.cur = 0,
            KeyCode::End => p.cur = len,
            KeyCode::Char('a') if ctrl => p.cur = 0,
            KeyCode::Char('e') if ctrl => p.cur = len,
            KeyCode::Char('u') if ctrl => {
                p.buf.drain(..byte_at(&p.buf, p.cur));
                p.cur = 0;
            }
            KeyCode::Char('w') if ctrl => {
                let head: Vec<char> = p.buf.chars().take(p.cur).collect();
                let keep = head.iter().rposition(|c| !c.is_whitespace()).map_or(0, |e| head[..e].iter().rposition(|c| c.is_whitespace()).map_or(0, |s| s + 1));
                p.buf.replace_range(byte_at(&p.buf, keep)..byte_at(&p.buf, p.cur), "");
                p.cur = keep;
            }
            KeyCode::Backspace if p.cur > 0 => {
                p.cur -= 1;
                p.buf.remove(byte_at(&p.buf, p.cur));
            }
            KeyCode::Delete if p.cur < len => drop(p.buf.remove(byte_at(&p.buf, p.cur))),
            KeyCode::Char(c) if !ctrl => {
                p.buf.insert(byte_at(&p.buf, p.cur), c);
                p.cur += 1;
            }
            _ => {}
        }
    }

    /// Keys that mean something only in the focused tab. Returns false if the key is not one of them.
    fn pane_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        let tab = self.tab();
        let page = match tab {
            Tab::Source => self.src_h,
            Tab::Memory => self.mem_rows,
            _ => self.areas[self.focus].height as usize,
        }
        .max(2) as isize;
        let step = match k.code {
            KeyCode::Char('j') | KeyCode::Down => Some(1),
            KeyCode::Char('k') | KeyCode::Up => Some(-1),
            KeyCode::PageDown => Some(page - 1),
            KeyCode::PageUp => Some(1 - page),
            KeyCode::Char('d') if ctrl => Some(page / 2),
            KeyCode::Char('u') if ctrl => Some(-page / 2),
            KeyCode::Char('g') | KeyCode::Home => Some(isize::MIN / 2),
            KeyCode::Char('G') | KeyCode::End => Some(isize::MAX / 2),
            _ => None,
        };
        if let Some(d) = step {
            self.scroll(tab, d);
            return true;
        }
        let tree = if tab == Tab::Watch { TreeId::Watch } else { TreeId::Vars };
        match (tab, k.code) {
            (Tab::Source, KeyCode::Char('h') | KeyCode::Left) => self.hscroll = self.hscroll.saturating_sub(8),
            (Tab::Source, KeyCode::Char('l') | KeyCode::Right) => self.hscroll += 8,
            (Tab::Source, KeyCode::Char('b') | KeyCode::Char(' ')) => self.toggle_line(self.cursor),
            (Tab::Source, KeyCode::Char('B')) | (Tab::Breaks, KeyCode::Char('e' | 'B')) => self.ask_bp(BpEdit::Cond),
            (Tab::Source | Tab::Breaks, KeyCode::Char('H')) => self.ask_bp(BpEdit::Hit),
            (Tab::Source | Tab::Breaks, KeyCode::Char('L')) => self.ask_bp(BpEdit::Log),
            (Tab::Source, KeyCode::Char('u')) => match self.cursor_location() {
                Some(loc) => self.run_to(&loc),
                None => self.msg = "no location on this line".into(),
            },
            (Tab::Source, KeyCode::Char('J')) => match self.line_bp(self.cursor) {
                Some(BpKind::Line(path, line)) if self.state == State::Stopped => self.command(format!("thread jump --file {} --line {line}", quoted(&path))),
                Some(BpKind::Addr(addr)) if self.state == State::Stopped => self.command(format!("thread jump --address {addr}")),
                _ => self.msg = "program is not stopped".into(),
            },
            (Tab::Source, KeyCode::Char('/')) => self.ask(Ask::Search, ""),
            (Tab::Source, KeyCode::Char('e')) => self.ask(Ask::Open, ""),
            (Tab::Source, KeyCode::Char('.')) if !self.frames.is_empty() => self.select_frame(self.frame),

            (Tab::Vars | Tab::Watch, KeyCode::Enter | KeyCode::Char(' ')) => self.toggle(tree, None),
            (Tab::Vars | Tab::Watch, KeyCode::Char('l') | KeyCode::Right) => self.toggle(tree, Some(true)),
            (Tab::Vars | Tab::Watch, KeyCode::Char('h') | KeyCode::Left) => self.toggle(tree, Some(false)),
            (Tab::Vars | Tab::Watch, KeyCode::Char('=' | 'W' | 'm')) => {
                let t = self.tree(tree);
                let Some(v) = t.rows.get(t.sel()).cloned() else { return true };
                match k.code {
                    KeyCode::Char('m') => {
                        self.mem_expr = if v.eval.is_empty() { v.mem } else { v.eval };
                        self.mem_off = 0;
                        self.show(Tab::Memory);
                        self.load_mem();
                    }
                    // Both need the container the variable was listed from, which top-level rows lack.
                    _ if v.parent == 0 => self.msg = "not available for this row; use the console (e.g. `expr x = 1`, `watchpoint set variable x`)".into(),
                    KeyCode::Char('=') => self.ask(Ask::Set { parent: v.parent, name: v.name, eval: v.eval }, &v.value),
                    _ => self.req("dataBreakpointInfo", json!({"variablesReference": v.parent, "name": v.name}), false, move |app, body| match body["dataId"]
                        .as_str()
                    {
                        Some(id) => {
                            let label = body["description"].as_str().unwrap_or(&v.name).to_string();
                            app.toggle_bp(BpKind::Data(id.to_string(), label));
                            app.show(Tab::Breaks);
                        }
                        None => app.msg = body["description"].as_str().unwrap_or("cannot watch this value").to_string(),
                    }),
                }
            }
            (Tab::Watch, KeyCode::Char('d') | KeyCode::Delete) => {
                let at = self.watch.sel();
                if let Some(root) = self.watch.rows[..self.watch.rows.len().min(at + 1)].iter().rfind(|r| r.depth == 0).map(|r| r.name.clone()) {
                    self.watches.retain(|w| *w != root);
                    self.eval_watches();
                }
            }

            (Tab::Breaks, KeyCode::Char(' ')) => self.toggle_listed(),
            (Tab::Breaks, KeyCode::Char('d') | KeyCode::Delete) => {
                let i = self.bp_list.selected().unwrap_or(0);
                if i < self.bps.len() {
                    self.delete_bp(i);
                }
            }
            (Tab::Breaks, KeyCode::Enter) => {
                let place = self.bps.get(self.bp_list.selected().unwrap_or(0)).and_then(|b| b.place()).map(|(path, line)| (path.to_string(), line));
                if let Some((path, line)) = place {
                    self.goto(&path, line);
                    self.show(Tab::Source);
                }
            }

            (Tab::Console, KeyCode::Enter | KeyCode::Char('i')) => self.ask(Ask::Console, ""),
            (Tab::Memory, KeyCode::Enter | KeyCode::Char('e')) => {
                let expr = self.mem_expr.clone();
                self.ask(Ask::Mem, &expr);
            }
            _ => return false,
        }
        true
    }

    /// Moves the selection (or view) of `tab` by `d` rows.
    fn scroll(&mut self, tab: Tab, d: isize) {
        match tab {
            Tab::Source => {
                self.cursor = (self.cursor as isize).saturating_add(d).clamp(0, self.lines().len().saturating_sub(1) as isize) as usize;
                self.reveal();
            }
            Tab::Vars => move_sel(&mut self.vars.list, self.vars.rows.len(), d),
            Tab::Watch => move_sel(&mut self.watch.list, self.watch.rows.len(), d),
            Tab::Breaks => move_sel(&mut self.bp_list, self.bps.len() + self.excs.len(), d),
            Tab::Stack => {
                move_sel(&mut self.stack, self.frames.len(), d);
                let i = self.stack.selected().unwrap_or(0);
                if i != self.frame && i < self.frames.len() {
                    self.select_frame(i);
                }
            }
            Tab::Threads => {
                move_sel(&mut self.thread_list, self.threads.len(), d);
                if let Some(&(id, _)) = self.threads.get(self.thread_list.selected().unwrap_or(0)).filter(|t| t.0 != self.thread) {
                    self.thread = id;
                    self.epoch += 1;
                    self.load_stack(None, false);
                }
            }
            Tab::Console => self.con_scroll = (self.con_scroll as isize).saturating_sub(d).clamp(0, self.console.len() as isize) as usize,
            Tab::Memory => {
                let rows = self.mem_rows.max(1) as isize;
                self.mem_off += d.clamp(-rows, rows) as i64 * 16;
                self.load_mem();
            }
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        let pane = self.areas.iter().position(|r| r.contains(pos));
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.msg.clear();
                if let Some(&(_, tab)) = self.tab_hits.iter().find(|(r, _)| r.contains(pos)) {
                    return self.show(tab);
                }
                let Some(pane) = pane else { return };
                self.focus = pane;
                let row = (m.row - self.areas[pane].y) as usize;
                match self.tab() {
                    Tab::Source => {
                        let line = self.top + row;
                        if line < self.lines().len() {
                            self.cursor = line;
                            // A click in the gutter toggles a breakpoint, like in a graphical debugger.
                            if m.column < self.areas[pane].x + self.gutter {
                                self.toggle_line(line);
                            }
                        }
                    }
                    tab @ (Tab::Vars | Tab::Watch) => {
                        let id = if tab == Tab::Watch { TreeId::Watch } else { TreeId::Vars };
                        let t = self.tree(id);
                        let i = t.list.offset() + row;
                        if i < t.rows.len() {
                            // Clicking the selected row again opens or closes it.
                            if t.list.selected() == Some(i) {
                                self.toggle(id, None);
                            } else {
                                t.list.select(Some(i));
                            }
                        }
                    }
                    Tab::Stack if self.stack.offset() + row < self.frames.len() => {
                        self.scroll(Tab::Stack, (self.stack.offset() + row) as isize - self.frame as isize)
                    }
                    Tab::Threads if self.thread_list.offset() + row < self.threads.len() => {
                        self.scroll(Tab::Threads, (self.thread_list.offset() + row) as isize - self.thread_list.selected().unwrap_or(0) as isize)
                    }
                    Tab::Breaks => {
                        let i = self.bp_list.offset() + row;
                        if i < self.bps.len() + self.excs.len() {
                            self.bp_list.select(Some(i));
                        }
                    }
                    _ => {}
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let Some(pane) = pane else { return };
                let d: isize = if m.kind == MouseEventKind::ScrollDown { 3 } else { -3 };
                if self.tabs[pane] == Tab::Source {
                    // The wheel moves the view; the cursor is dragged along only to stay visible.
                    let h = self.src_h.max(1);
                    self.top = (self.top as isize + d).clamp(0, self.lines().len().saturating_sub(1) as isize) as usize;
                    self.cursor = self.cursor.clamp(self.top, (self.top + h - 1).min(self.lines().len().saturating_sub(1)).max(self.top));
                } else {
                    self.scroll(self.tabs[pane], d);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app with no adapter behind it: enough for everything that is not about a running program.
    fn app() -> App {
        App::new(Config::default(), "/no/such/adapter".into(), std::sync::mpsc::channel().0, Vec::new())
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Msg::Input(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))));
    }

    fn ctrl(app: &mut App, c: char) {
        app.handle(Msg::Input(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))));
    }

    /// Types characters; `\n` is Enter.
    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) });
        }
    }

    fn input(app: &App) -> (&str, usize) {
        let p = app.prompt.as_ref().expect("a prompt should be open");
        (p.buf.as_str(), p.cur)
    }

    /// A file of 30 lines; lines 5 and 20 contain "needle".
    fn text_file(name: &str) -> String {
        let path = std::env::temp_dir().join(format!("lldbf-unit-{}-{name}", std::process::id()));
        let text: String = (1..=30).map(|n| if n == 5 || n == 20 { format!("needle {n}\n") } else { format!("line {n}\n") }).collect();
        std::fs::write(&path, text).unwrap();
        path.canonicalize().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn decodes_base64_and_addresses() {
        assert_eq!(base64("aGVsbG8="), b"hello");
        assert_eq!(base64("4D8Auek7QLnoQ0C5CAEJCw==").len(), 16);
        assert_eq!(base64(""), b"");
        assert_eq!(parse_addr("0x16FDFD7DC"), Some(0x16FDFD7DC));
        assert_eq!(parse_addr("0XfF"), Some(255));
        assert_eq!(parse_addr(" 4096 "), Some(4096));
        assert_eq!(parse_addr("\"text\""), None);
        assert_eq!(parse_addr("-1"), None);
    }

    #[test]
    fn drops_the_echo_of_older_lldb_dap() {
        assert_eq!(without_echo("(lldb) lldbf 7b7d\n{\"a\": 1}\n", "lldbf 7b7d"), "{\"a\": 1}\n");
        assert_eq!(without_echo("(lldb) command alias o finish\n", "command alias o finish"), "");
        // Newer ones reply with the output alone; and only the very command is taken for an echo.
        assert_eq!(without_echo("{\"a\": 1}\n", "lldbf 7b7d"), "{\"a\": 1}\n");
        assert_eq!(without_echo("(lldb) other\nx", "bt"), "(lldb) other\nx");
        assert_eq!(without_echo("", "bt"), "");
    }

    #[test]
    fn quotes_paths_for_lldb() {
        assert_eq!(quoted("/a/b c.rs"), "\"/a/b c.rs\"");
        assert_eq!(quoted("we\"ird\\name"), "\"we\\\"ird\\\\name\"");
    }

    #[test]
    fn console_output_is_cleaned_and_joined() {
        let mut a = app();
        // Colour codes, tabs and carriage returns from the program must not reach the screen as they are.
        a.print(Cat::Out, "plain\n\x1b[1;31mred\x1b[0m text\tend\r\n");
        // Output arrives in arbitrary pieces; a line is complete only at its newline...
        a.print(Cat::Out, "par");
        a.print(Cat::Out, "tial\nopen");
        // ...but another stream does not continue it.
        a.print(Cat::Err, "other stream\n");
        a.print(Cat::Out, "\n");
        let lines: Vec<&str> = a.console.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(lines, ["plain", "red text    end", "partial", "open", "other stream", ""]);
        assert!(a.console[4].0 == Cat::Err && a.console[3].0 == Cat::Out);
    }

    #[test]
    fn console_scrollback_is_bounded() {
        let mut a = app();
        for i in 0..12_500 {
            a.print(Cat::Out, &format!("line {i}\n"));
        }
        assert!(a.console.len() <= 10_000);
        assert_eq!(a.console.last().unwrap().1, "line 12499");
    }

    #[test]
    fn command_line_editing() {
        let mut a = app();
        typed(&mut a, ":break set  --name main");
        assert_eq!((a.tab(), input(&a)), (Tab::Console, ("break set  --name main", 22)));
        // Ctrl-W removes the word before the cursor, with the blanks after it.
        ctrl(&mut a, 'w');
        assert_eq!(input(&a), ("break set  --name ", 18));
        ctrl(&mut a, 'w');
        assert_eq!(input(&a), ("break set  ", 11));
        ctrl(&mut a, 'a');
        typed(&mut a, "x");
        press(&mut a, KeyCode::Delete);
        assert_eq!(input(&a), ("xreak set  ", 1));
        ctrl(&mut a, 'e');
        press(&mut a, KeyCode::Backspace);
        press(&mut a, KeyCode::Backspace);
        assert_eq!(input(&a), ("xreak set", 9));
        // The cursor counts characters, not bytes.
        for _ in 0..3 {
            press(&mut a, KeyCode::Left);
        }
        typed(&mut a, "é→");
        assert_eq!(input(&a), ("xreak é→set", 8));
        press(&mut a, KeyCode::Backspace);
        press(&mut a, KeyCode::Home);
        press(&mut a, KeyCode::Right);
        press(&mut a, KeyCode::End);
        press(&mut a, KeyCode::Right);
        assert_eq!(input(&a), ("xreak éset", 10));
        press(&mut a, KeyCode::Left);
        ctrl(&mut a, 'u');
        assert_eq!(input(&a), ("t", 0));
        // Backspace at the start and Delete at the end do nothing.
        press(&mut a, KeyCode::Backspace);
        press(&mut a, KeyCode::End);
        press(&mut a, KeyCode::Delete);
        assert_eq!(input(&a), ("t", 1));
        press(&mut a, KeyCode::Esc);
        assert!(a.prompt.is_none());
    }

    #[test]
    fn command_history() {
        let mut a = app();
        typed(&mut a, ":first\nsecond\n");
        assert_eq!(input(&a), ("", 0));
        press(&mut a, KeyCode::Up);
        assert_eq!(input(&a), ("second", 6));
        press(&mut a, KeyCode::Up);
        press(&mut a, KeyCode::Up);
        assert_eq!(input(&a).0, "first");
        press(&mut a, KeyCode::Down);
        assert_eq!(input(&a).0, "second");
        press(&mut a, KeyCode::Down);
        assert_eq!(input(&a).0, "");
        // As in lldb, an empty line runs the last command again; repeats are not recorded twice.
        typed(&mut a, "\n\n");
        let echoed: Vec<&str> = a.console.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(echoed, ["(lldb) first", "(lldb) second", "(lldb) second", "(lldb) second"]);
        assert_eq!(a.history, ["first", "second"]);
    }

    #[test]
    fn quitting() {
        for command in ["q", "quit", "exit"] {
            let mut a = app();
            typed(&mut a, &format!(":{command}\n"));
            assert!(a.quit, "{command}");
        }
        let mut a = app();
        // Ctrl-C does not quit (it pauses a running program); it says what does.
        ctrl(&mut a, 'c');
        assert!(!a.quit && a.msg == "press q to quit");
        typed(&mut a, "q");
        assert!(a.quit);
        let mut a = app();
        a.handle(Msg::Hangup);
        assert!(a.quit);
    }

    #[test]
    fn opens_files_moves_and_searches() {
        let path = text_file("open.txt");
        let mut a = app();
        (a.src_h, a.areas[0]) = (10, Rect::new(0, 1, 60, 10));
        typed(&mut a, &format!("e{path}:12\n"));
        assert_eq!((a.src.as_str(), a.cursor, a.lines().len()), (path.as_str(), 11, 30));
        assert!(a.top <= 11 && 11 < a.top + 10, "line 12 should be in view, top is {}", a.top);
        // A bare number is a line of the open file.
        typed(&mut a, "e3\n");
        assert_eq!(a.cursor, 2);
        // Search goes forward from the cursor and wraps; an empty pattern repeats the last one.
        typed(&mut a, "/needle\n");
        assert_eq!(a.cursor, 4);
        typed(&mut a, "/\n");
        assert_eq!(a.cursor, 19);
        typed(&mut a, "/\n");
        assert_eq!(a.cursor, 4);
        typed(&mut a, "/absent\n");
        assert_eq!((a.cursor, a.msg.as_str()), (4, "not found: absent"));
        typed(&mut a, "e/no/such/file.c\n");
        assert!(a.msg.starts_with("/no/such/file.c: ") && a.src == path);

        // Moving keeps the cursor inside the file and inside the view.
        typed(&mut a, "G");
        assert_eq!(a.cursor, 29);
        assert!(a.top + 10 > 29);
        typed(&mut a, "jjg");
        assert_eq!((a.cursor, a.top), (0, 0));
        typed(&mut a, "kjj");
        assert_eq!(a.cursor, 2);
        press(&mut a, KeyCode::PageDown);
        assert_eq!(a.cursor, 11);
        ctrl(&mut a, 'u');
        assert_eq!(a.cursor, 6);
        typed(&mut a, "ll");
        assert_eq!(a.hscroll, 16);
        typed(&mut a, "hhh");
        assert_eq!(a.hscroll, 0);

        // The mouse wheel moves the view and drags the cursor along only as far as needed.
        typed(&mut a, "g");
        let wheel = |kind| Msg::Input(Event::Mouse(MouseEvent { kind, column: 5, row: 5, modifiers: KeyModifiers::NONE }));
        a.handle(wheel(MouseEventKind::ScrollDown));
        assert_eq!((a.top, a.cursor), (3, 3));
        a.handle(wheel(MouseEventKind::ScrollUp));
        assert_eq!((a.top, a.cursor), (0, 3));
        // A click puts the cursor on the line.
        a.handle(Msg::Input(Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 30, row: 8, modifiers: KeyModifiers::NONE })));
        assert_eq!(a.cursor, 7);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn tabs_focus_zoom_and_help() {
        let mut a = app();
        assert_eq!((a.tab(), a.tabs), (Tab::Source, [Tab::Source, Tab::Vars, Tab::Stack, Tab::Console]));
        typed(&mut a, "6");
        assert_eq!((a.tab(), a.focus), (Tab::Breaks, 2));
        press(&mut a, KeyCode::Tab);
        assert_eq!(a.tab(), Tab::Console);
        press(&mut a, KeyCode::Tab);
        assert_eq!(a.tab(), Tab::Source);
        press(&mut a, KeyCode::BackTab);
        press(&mut a, KeyCode::BackTab);
        // The pane remembers which of its tabs was showing.
        assert_eq!(a.tab(), Tab::Breaks);
        typed(&mut a, "38");
        assert_eq!((a.tabs, a.focus), ([Tab::Source, Tab::Watch, Tab::Breaks, Tab::Memory], 3));
        typed(&mut a, "z");
        assert!(a.zoom);
        press(&mut a, KeyCode::Esc);
        assert!(!a.zoom);
        // Any key closes the help, and is not acted on.
        typed(&mut a, "?");
        assert!(a.help);
        typed(&mut a, "q");
        assert!(!a.help && !a.quit);
        typed(&mut a, "xD");
        assert!(a.hex && a.disasm);
    }

    #[test]
    fn breakpoints_can_be_edited_before_any_session() {
        let path = text_file("bps.txt");
        let mut a = app();
        typed(&mut a, &format!("e{path}:4\nb"));
        assert_eq!(a.bps.iter().map(|b| &b.kind).collect::<Vec<_>>(), [&BpKind::Line(path.clone(), 4)]);
        assert_eq!((a.bp_on_line(3), a.bp_on_line(4)), (Some(0), None));
        typed(&mut a, "b");
        assert!(a.bps.is_empty());
        // F9 does the same from anywhere.
        press(&mut a, KeyCode::F(9));
        assert_eq!(a.bps.len(), 1);
        // `B` on a line that has one edits its condition; on another line it makes a new one.
        typed(&mut a, "Bx > 1\n");
        assert_eq!((a.bps.len(), a.bps[0].cond.as_str()), (1, "x > 1"));
        typed(&mut a, "jB");
        assert_eq!(input(&a).0, "");
        typed(&mut a, "y\n");
        assert_eq!((a.bps.len(), a.bps[1].kind.clone(), a.bps[1].cond.as_str()), (2, BpKind::Line(path.clone(), 5), "y"));
        // A function breakpoint, from the prompt; an empty name makes none.
        typed(&mut a, "F\nFparse\n");
        assert_eq!((a.bps.len(), a.bps[2].kind.clone(), a.tab()), (3, BpKind::Func("parse".into()), Tab::Breaks));
        // In the list: off and on, edit the condition, jump to the line, delete.
        typed(&mut a, " ");
        assert!(!a.bps[0].on);
        typed(&mut a, " e");
        assert_eq!(input(&a).0, "x > 1");
        ctrl(&mut a, 'u');
        typed(&mut a, "\n");
        assert!(a.bps[0].on && a.bps[0].cond.is_empty());
        typed(&mut a, "j");
        press(&mut a, KeyCode::Enter);
        assert_eq!((a.tab(), a.cursor), (Tab::Source, 4));
        typed(&mut a, "6Gd");
        assert_eq!(a.bps.len(), 2);
        press(&mut a, KeyCode::Delete);
        press(&mut a, KeyCode::Delete);
        press(&mut a, KeyCode::Delete);
        assert!(a.bps.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn watches_are_kept_without_a_program() {
        let mut a = app();
        typed(&mut a, "wtotal * 2\nwp.x\nwtotal * 2\nw\n");
        // No duplicates, no empty ones.
        assert_eq!(a.watches, ["total * 2", "p.x"]);
        assert_eq!((a.tab(), a.watch.rows.len()), (Tab::Watch, 2));
        assert!(a.watch.rows.iter().all(|r| r.value.is_empty()));
        typed(&mut a, "jd");
        assert_eq!(a.watches, ["total * 2"]);
    }

    #[test]
    fn run_keys_without_a_program_say_why() {
        let mut a = app();
        typed(&mut a, "n");
        assert_eq!(a.msg, "program is not running; press R to restart");
        typed(&mut a, "p");
        assert_eq!(a.msg, "program is not running");
        typed(&mut a, "I");
        assert_eq!(a.msg, "program is not running");
        typed(&mut a, "u");
        assert_eq!(a.msg, "no location on this line");
        // Running needs the adapter, which this app does not have.
        typed(&mut a, "c");
        assert!(a.state == State::Exited && a.status.starts_with("cannot start /no/such/adapter"), "{}", a.status);
    }
}
