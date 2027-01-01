mod adapter;
mod app;
mod dap;
#[cfg(test)]
mod e2e;
mod highlight;
mod theme;
mod ui;

use std::io::stdout;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{env, fs, panic, thread};

use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;

use app::{App, Backend, Bp, BpKind, Config, Msg, State};

const USAGE: &str = "\
Usage: lldbf [options] <program> [program args...]
       lldbf [options] --pid <pid>

A terminal debugger for C, C++, Objective-C, Rust and Swift. Other compiled
languages can be stepped through, but their variables are not shown.

Options:
  -p, --pid <pid>       attach to a running process
  -b, --break <where>   breakpoint at file:line or on a function (repeatable)
  -m, --map <old=new>   the sources were at <old> when the program was built, and are
                        at <new> now (repeatable)
  -C, --cwd <dir>       working directory of the program
  -e, --env <KEY=VAL>   environment variable for the program (repeatable)
  -t, --tty <device>    give the program this terminal for its input and output
                        (run `tty` in another terminal to get the device name)
  -A, --adapter <name>  codelldb, or lldb-dap for Swift (chosen by itself for Swift programs)
  -T, --theme <name>    colours: tokyonight (default) or carbonfox
  -h, --help            show this help
  -V, --version         show versions

The program starts paused: place breakpoints, then press c to run. Press ? for keys.
Build with debug info (-g, or a cargo debug build) so there is something to show.

Environment:
  LLDBF_ADAPTER    the codelldb adapter to use instead of the one lldbf was installed with
  LLDBF_LLDB_DAP   the lldb-dap to use instead of the one from Xcode or the PATH
  LLDBF_THEME      the theme to use when --theme is not given
  LLDBF_LOG        write the debug adapter protocol traffic to this file";

/// Whether the executable contains Rust code (its panic machinery is linked in),
/// and whether it contains Swift code (it uses the Swift runtime).
fn languages(path: &str) -> (bool, bool) {
    let data = fs::read(path).unwrap_or_default();
    let has = |marker: &[u8]| data.windows(marker.len()).any(|w| w == marker);
    // The name of Swift's runtime library, spelled backwards here so that lldbf, which only
    // mentions it, does not itself pass for a Swift program.
    let swift_runtime: Vec<u8> = std::hint::black_box(b"eroCtfiwsbil").iter().rev().copied().collect();
    (has(b"rust_begin_unwind"), has(&swift_runtime))
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<(Config, Vec<Bp>)>, String> {
    let mut cfg = Config { cwd: env::current_dir().map_err(|e| e.to_string())?.to_string_lossy().into_owned(), ..Config::default() };
    let mut bps = Vec::new();
    let mut theme = env::var("LLDBF_THEME").ok();
    let mut backend = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "-V" | "--version" => {
                println!("lldbf {} (fork of CodeLLDB {})", env!("CARGO_PKG_VERSION"), adapter::VERSION);
                std::process::exit(0);
            }
            "-p" | "--pid" => cfg.pid = Some(value()?.parse().map_err(|_| "--pid needs a process id")?),
            "-C" | "--cwd" => cfg.cwd = value()?,
            "-t" | "--tty" => cfg.tty = Some(value()?),
            "-T" | "--theme" => theme = Some(value()?),
            "-A" | "--adapter" => {
                backend = Some(match value()?.as_str() {
                    "codelldb" => Backend::CodeLldb,
                    "lldb-dap" => Backend::LldbDap,
                    other => return Err(format!("unknown adapter {other}; there are: codelldb, lldb-dap")),
                })
            }
            "-e" | "--env" => {
                let pair = value()?;
                let (k, v) = pair.split_once('=').ok_or("--env needs KEY=VALUE")?;
                cfg.env.push((k.to_string(), v.to_string()));
            }
            "-m" | "--map" => {
                let pair = value()?;
                let (from, to) = pair.split_once('=').filter(|(from, _)| !from.is_empty()).ok_or("--map needs OLD=NEW")?;
                let to = fs::canonicalize(to).map_err(|e| format!("{to}: {e}"))?;
                cfg.map.push((from.to_string(), to.to_string_lossy().into_owned()));
            }
            "-b" | "--break" => {
                let spec = value()?;
                bps.push(Bp::new(match spec.rsplit_once(':') {
                    // Debug info records absolute paths, so that is what a breakpoint has to name.
                    Some((file, line)) if line.parse::<usize>().is_ok() => {
                        let path = fs::canonicalize(file).map_err(|e| format!("{file}: {e}"))?;
                        BpKind::Line(path.to_string_lossy().into_owned(), line.parse().unwrap_or(1))
                    }
                    _ => BpKind::Func(spec),
                }));
            }
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ => {
                // Everything after the program belongs to the program.
                cfg.program = arg;
                cfg.args = args.collect();
                break;
            }
        }
    }
    let exe = match cfg.pid {
        // The executable of the process: Linux has a link to it, elsewhere `ps` knows the path.
        Some(pid) if cfg.program.is_empty() => match fs::canonicalize(format!("/proc/{pid}/exe")) {
            Ok(exe) => exe.to_string_lossy().into_owned(),
            Err(_) => {
                let out = std::process::Command::new("ps").args(["-o", "comm=", "-p", &pid.to_string()]).output();
                out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
            }
        },
        Some(_) => return Err("give either a program or --pid, not both".into()),
        None if cfg.program.is_empty() => return Err("no program given".into()),
        None => cfg.program.clone(),
    };
    if let Some(name) = theme {
        cfg.theme = theme::index(&name).ok_or(format!("unknown theme {name}; there are: {}", theme::NAMES.join(", ")))?;
    }
    let (rust, swift) = languages(&exe);
    cfg.rust = rust;
    // Only Apple's LLDB, which lldb-dap drives, understands Swift's variables.
    cfg.backend = backend.unwrap_or(if swift { Backend::LldbDap } else { Backend::CodeLldb });
    // Debug info and the adapter use resolved paths; ours has to compare equal to them.
    if let Ok(dir) = fs::canonicalize(&cfg.cwd) {
        cfg.cwd = dir.to_string_lossy().into_owned();
    }
    Ok(Some((cfg, bps)))
}

fn main() -> ExitCode {
    let (mut cfg, bps) = match parse(env::args().skip(1)) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("lldbf: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut note = None;
    let lldb_dap = if cfg.backend == Backend::LldbDap { adapter::lldb_dap() } else { None };
    if cfg.backend == Backend::LldbDap && lldb_dap.is_none() {
        cfg.backend = Backend::CodeLldb;
        note = Some(
            "lldb-dap was not found (it comes with Xcode and with Swift toolchains), so CodeLLDB is used: Swift code can be stepped through, but its variables will not show.\n",
        );
    }
    let adapter = match lldb_dap.map_or_else(adapter::codelldb, Ok) {
        Ok(path) => path,
        Err(e) => {
            eprintln!("lldbf: {e}");
            return ExitCode::FAILURE;
        }
    };

    theme::set(cfg.theme);
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(cfg, adapter, tx.clone(), bps);
    if let Some(note) = note {
        app.print(app::Cat::Err, note);
    }
    let mut terminal = ratatui::init();
    let _ = execute!(stdout(), EnableMouseCapture);
    // ratatui's panic hook restores the screen but knows nothing about the mouse.
    let hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        hook(info);
    }));
    let hangup = tx.clone();
    thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if tx.send(Msg::Input(ev)).is_err() {
                return;
            }
        }
        // No more input can arrive; quit rather than sit there holding the debuggee.
        let _ = tx.send(Msg::Hangup);
    });

    // A closed terminal or a plain `kill` must not leave the debugged program behind: quit properly instead of dying.
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGHUP, signal_hook::consts::SIGTERM]) {
        let tx = hangup;
        thread::spawn(move || {
            if signals.forever().next().is_some() {
                let _ = tx.send(Msg::Hangup);
            }
        });
    }

    app.start(false);
    let mut result = Ok(());
    let mut still = None;
    while !app.quit {
        if still.is_none()
            && let Err(e) = terminal.draw(|f| ui::draw(f, &mut app))
        {
            result = Err(e);
            break;
        }
        let msg = match still {
            Some(until) => rx.recv_timeout(until - Instant::now().min(until)),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let before = app.state;
        match msg {
            Ok(msg) => app.handle(msg),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // The adapter answers in bursts; take what is already there and redraw once.
        while let Ok(msg) = rx.try_recv() {
            app.handle(msg);
        }
        still = stands_still(still, before, &app, Instant::now());
    }
    app.shutdown();
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lldbf: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Until when to leave the screen as it is. Most steps are over at once: to show that the program runs in between would only flicker.
fn stands_still(still: Option<Instant>, before: State, app: &App, now: Instant) -> Option<Instant> {
    let resumed = before != State::Running && app.state == State::Running;
    still.or(resumed.then(|| now + Duration::from_millis(100))).filter(|until| now < *until && app.is_busy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_run_is_not_shown() {
        let mut app = App::new(Config::default(), "/no/such/adapter".into(), mpsc::channel().0, Vec::new());
        let now = Instant::now();
        let later = |ms| now + Duration::from_millis(ms);
        app.state = State::Running;
        let still = stands_still(None, State::Stopped, &app, now);
        assert_eq!(still, Some(later(100)));
        // It is not put off any further, so the screen moves while a key for steps is held down.
        assert_eq!(stands_still(still, State::Stopped, &app, later(60)), still);
        assert_eq!(stands_still(still, State::Running, &app, later(100)), None);
        assert_eq!(stands_still(None, State::Running, &app, later(200)), None);
        app.state = State::Stopped;
        assert_eq!(stands_still(still, State::Running, &app, later(5)), None);
    }

    fn parsed(args: &[&str]) -> Result<Option<(Config, Vec<Bp>)>, String> {
        parse(args.iter().map(|a| a.to_string()))
    }

    fn error(args: &[&str]) -> String {
        parsed(args).err().expect("should be rejected")
    }

    #[test]
    fn parses_options_and_leaves_the_rest_to_the_program() {
        let (cfg, bps) =
            parsed(&["-C", "/", "-e", "A=1", "--env", "B=x=y", "-t", "/dev/ttys001", "-b", "main", "prog", "--flag", "-b", "-h"]).unwrap().unwrap();
        assert_eq!((cfg.program.as_str(), cfg.cwd.as_str(), cfg.pid, cfg.rust), ("prog", "/", None, false));
        // Options after the program name are the program's own, even ones we know.
        assert_eq!(cfg.args, ["--flag", "-b", "-h"]);
        assert_eq!(cfg.env, [("A".to_string(), "1".to_string()), ("B".to_string(), "x=y".to_string())]);
        assert_eq!(cfg.tty.as_deref(), Some("/dev/ttys001"));
        assert_eq!(bps.iter().map(|b| &b.kind).collect::<Vec<_>>(), [&BpKind::Func("main".into())]);
    }

    #[test]
    fn defaults_to_the_current_directory_resolved() {
        let (cfg, bps) = parsed(&["prog"]).unwrap().unwrap();
        assert_eq!(cfg.cwd, fs::canonicalize(".").unwrap().to_string_lossy());
        assert!(bps.is_empty() && cfg.args.is_empty() && cfg.env.is_empty() && cfg.tty.is_none());
    }

    #[test]
    fn resolves_the_file_of_a_line_breakpoint() {
        // Tests run in the package directory, so this file exists.
        let (_, bps) = parsed(&["--break", "Cargo.toml:3", "-b", "ns::func", "prog"]).unwrap().unwrap();
        let cargo_toml = fs::canonicalize("Cargo.toml").unwrap().to_string_lossy().into_owned();
        assert_eq!(bps[0].kind, BpKind::Line(cargo_toml, 3));
        // A colon without a line number is part of a function name.
        assert_eq!(bps[1].kind, BpKind::Func("ns::func".into()));
        assert!(error(&["-b", "no-such-file.c:3", "prog"]).starts_with("no-such-file.c: "));
    }

    #[test]
    fn chooses_the_adapter() {
        // CodeLLDB unless the program is Swift (see the Swift session tests) or it is asked for.
        assert_eq!(parsed(&["prog"]).unwrap().unwrap().0.backend, Backend::CodeLldb);
        assert_eq!(parsed(&["--adapter", "lldb-dap", "prog"]).unwrap().unwrap().0.backend, Backend::LldbDap);
        assert_eq!(parsed(&["-A", "codelldb", "prog"]).unwrap().unwrap().0.backend, Backend::CodeLldb);
        assert_eq!(error(&["-A", "gdb", "prog"]), "unknown adapter gdb; there are: codelldb, lldb-dap");
    }

    #[test]
    fn chooses_the_theme() {
        assert_eq!(parsed(&["--theme", "carbonfox", "prog"]).unwrap().unwrap().0.theme, 1);
        assert_eq!(parsed(&["-T", "TokyoNight", "prog"]).unwrap().unwrap().0.theme, 0);
        assert_eq!(error(&["--theme", "solarized", "prog"]), "unknown theme solarized; there are: tokyonight, carbonfox");
        assert_eq!(error(&["--theme"]), "--theme needs a value");
    }

    #[test]
    fn rejects_bad_command_lines() {
        assert_eq!(error(&[]), "no program given");
        assert_eq!(error(&["--bogus", "prog"]), "unknown option --bogus");
        assert_eq!(error(&["-C"]), "-C needs a value");
        assert_eq!(error(&["--pid", "abc"]), "--pid needs a process id");
        assert_eq!(error(&["-p", "1", "prog"]), "give either a program or --pid, not both");
        assert_eq!(error(&["-m", "/src", "prog"]), "--map needs OLD=NEW");
        assert!(error(&["-m", "/src=/no/such/dir", "prog"]).starts_with("/no/such/dir: "));
        assert_eq!(error(&["-e", "NOVALUE", "prog"]), "--env needs KEY=VALUE");
        assert!(parsed(&["-h"]).unwrap().is_none() && parsed(&["-b", "x", "--help"]).unwrap().is_none());
    }

    #[test]
    fn attaching_finds_the_language_of_the_process() {
        // This test binary is a Rust program.
        let me = std::process::id().to_string();
        let (cfg, _) = parsed(&["--pid", &me]).unwrap().unwrap();
        assert_eq!(cfg.pid, Some(std::process::id() as u64));
        assert!(cfg.program.is_empty() && cfg.rust);
    }

    #[test]
    fn recognises_rust_executables() {
        // lldbf itself: Rust, and not Swift although it knows the name of Swift's runtime.
        assert_eq!(languages(&env::current_exe().unwrap().to_string_lossy()), (true, false));
        assert_eq!(languages("/bin/ls"), (false, false));
        assert_eq!(languages("/no/such/file"), (false, false));
    }
}
