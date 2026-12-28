//! End-to-end tests: real programs under the real adapter, driven by key presses and drawn to an
//! off-screen terminal. They need `cc`, `c++` and `rustc`.

mod breakpoints;
mod sessions;
mod swift;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use std::{env, fs};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use crate::app::{App, Backend, Bp, Config, Msg, State};
use crate::{adapter, ui};

/// A program built in a directory of its own.
struct Program {
    dir: PathBuf,
    /// Absolute paths of the source file and the executable.
    src: String,
    exe: String,
}

impl Program {
    /// Compiles `source`; the extension of `file` picks the compiler.
    fn build(file: &str, source: &str) -> Program {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!("lldbf-e2e-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let program = Program { src: dir.join(file).to_string_lossy().into_owned(), exe: dir.join("prog").to_string_lossy().into_owned(), dir };
        program.rebuild(source);
        program
    }

    /// Replaces the source and compiles it again into the same executable.
    fn rebuild(&self, source: &str) {
        fs::write(&self.src, source).unwrap();
        let compiler: &[&str] = match self.src.rsplit('.').next() {
            Some("c") => &["cc", "-O0"],
            Some("cpp") => &["c++", "-std=c++17", "-O0"],
            Some("swift") => &["swiftc", "-Onone"],
            _ => &["rustc"],
        };
        let status = Command::new(compiler[0]).args(&compiler[1..]).args(["-g", "-o", &self.exe, &self.src]).status().unwrap();
        assert!(status.success(), "{} failed", compiler[0]);
    }

    fn config(&self, args: &[&str]) -> Config {
        Config {
            rust: crate::languages(&self.exe).0,
            program: self.exe.clone(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: self.dir.to_string_lossy().into_owned(),
            ..Config::default()
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Session {
    app: App,
    rx: Receiver<Msg>,
    program: Program,
}

impl Session {
    /// Builds `source` and opens it in the debugger, loaded and waiting to be run.
    fn new(file: &str, source: &str, args: &[&str]) -> Session {
        Session::with(Backend::CodeLldb, file, source, args)
    }

    /// The same under the given adapter.
    fn with(backend: Backend, file: &str, source: &str, args: &[&str]) -> Session {
        let program = Program::build(file, source);
        let cfg = Config { backend, ..program.config(args) };
        let mut s = Session::start(program, cfg, Vec::new());
        s.wait("main to be located", |a| a.state == State::Ready && !a.src.is_empty());
        s
    }

    fn start(program: Program, cfg: Config, bps: Vec<Bp>) -> Session {
        let (tx, rx) = mpsc::channel();
        let adapter = match cfg.backend {
            Backend::CodeLldb => adapter::codelldb().unwrap(),
            Backend::LldbDap => adapter::lldb_dap().expect("lldb-dap"),
        };
        let mut s = Session { app: App::new(cfg, adapter, tx, bps), rx, program };
        s.screen(); // gives the panes a size, as on a real terminal
        s.app.start(false);
        s
    }

    /// Feeds adapter messages to the app until `done` holds and, unless the program is running, the app has caught up
    /// with everything it asked for: a stop is looked at once it is fully fetched, not while old values linger.
    fn wait(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !(done(&self.app) && (matches!(self.app.state, State::Starting | State::Running) || self.app.idle())) {
            let msg = self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            let Ok(msg) = msg else {
                let screen = self.screen();
                panic!("timed out waiting for {what}: state {:?}, status {:?}\n{}\n{screen}", self.app.state, self.app.status, self.log())
            };
            self.app.handle(msg);
        }
    }

    /// Waits for the program to stop with its innermost frame on `line`.
    fn stops_at(&mut self, line: usize) {
        self.wait(&format!("a stop at line {line}"), |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.line == line));
    }

    fn key(&mut self, code: KeyCode) {
        self.app.handle(Msg::Input(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))));
    }

    fn ctrl(&mut self, c: char) {
        self.app.handle(Msg::Input(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))));
    }

    /// Types characters; `\n` is Enter.
    fn keys(&mut self, text: &str) {
        for c in text.chars() {
            self.key(if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) });
        }
    }

    /// Runs a line in the LLDB console and leaves the command line again.
    fn command(&mut self, line: &str) {
        self.keys(&format!(":{line}\n"));
        self.key(KeyCode::Esc);
    }

    fn click(&mut self, column: u16, row: u16) {
        let kind = MouseEventKind::Down(MouseButton::Left);
        self.app.handle(Msg::Input(Event::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE })));
    }

    fn screen(&mut self) -> String {
        let mut terminal = Terminal::new(TestBackend::new(150, 46)).unwrap();
        terminal.draw(|f| ui::draw(f, &mut self.app)).unwrap();
        let buf = terminal.backend().buffer();
        buf.content.chunks(buf.area.width as usize).map(|row| row.iter().map(|c| c.symbol()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    fn log(&self) -> String {
        self.app.console.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n")
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.app.vars.rows.iter().find(|v| v.name == name).map(|v| v.value.as_str())
    }

    /// Moves the selection of the Variables tab onto `name` and focuses the tab.
    fn select_var(&mut self, name: &str) {
        let row = self.app.vars.rows.iter().position(|v| v.name == name).unwrap_or_else(|| panic!("no variable {name}"));
        self.key(KeyCode::Char('2'));
        self.app.vars.list.select(Some(row));
    }

    /// Line of the frame shown in the source pane.
    fn shown_line(&self) -> usize {
        self.app.frames[self.app.frame].line
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.app.shutdown();
    }
}
