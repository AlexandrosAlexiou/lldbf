//! The lldb-dap adapter: Swift, which only it can show, and the other languages under it.

use std::process::Command;

use ratatui::crossterm::event::KeyCode;

use super::Session;
use super::breakpoints::{hits_and_messages, moved_sources};
use super::sessions::{DEMO_C, attach_and_detach};
use crate::adapter;
use crate::app::{Backend, BpKind, State, Tab};

/// `add` is at lines 13-16, `parse` at 18-21, the top-level code from line 23.
const MAIN_SWIFT: &str = r#"struct Point { var x: Int; var y: Int }

enum ParseError: Error { case empty }

class Counter {
    var count = 0
    func bump() -> Int {
        count += 1
        return count
    }
}

func add(_ a: Int, _ b: Int) -> Int {
    let sum = a + b
    return sum
}

func parse(_ text: String) throws -> Int {
    if text.isEmpty { throw ParseError.empty }
    return text.count
}

var p = Point(x: 1, y: 2)
let names = ["ada", "bob"]
let ages: [String: Int] = ["ada": 36]
let maybe: Int? = 7
let counter = Counter()
var total = 0
for n in [10, 20, 30] {
    total = add(total, n)
    p.x += counter.bump()
}
do { _ = try parse("") } catch { print("caught \(error)") }
if CommandLine.arguments.count > 1, let line = readLine() { print("hello \(line)") }
print("total \(total) \(p) \(names) \(ages) \(String(describing: maybe))")
"#;

/// These tests need Apple's adapter, and the Swift ones its compiler. Where they are missing there is nothing to test.
fn available(swift: bool) -> bool {
    let swiftc = !swift || Command::new("swiftc").arg("--version").output().is_ok_and(|o| o.status.success());
    let found = swiftc && adapter::lldb_dap().is_some();
    if !found {
        eprintln!("skipped: needs lldb-dap{}", if swift { " and swiftc" } else { "" });
    }
    found
}

#[test]
fn debugs_a_swift_program() {
    if !available(true) {
        return;
    }
    let mut s = Session::with(Backend::LldbDap, "main.swift", MAIN_SWIFT, &[]);
    let src = s.program.src.clone();

    // A Swift program is given to lldb-dap without being asked.
    let (cfg, _) = crate::parse([s.program.exe.clone()].into_iter()).unwrap().unwrap();
    assert_eq!((cfg.backend, cfg.rust), (Backend::LldbDap, false));
    // Before running, the first of the file's top-level statements is on screen.
    assert_eq!((s.app.src.as_str(), s.app.cursor + 1), (src.as_str(), 23));
    // The adapter's switches include Swift's errors; none is on to begin with.
    assert!(s.app.excs.iter().any(|e| e.label == "Swift Throw") && s.app.excs.iter().all(|e| !e.on));

    // A function breakpoint, by the function's plain name.
    s.keys("Fadd\n");
    s.wait("the function breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0 && a.bps[0].loc.is_some());
    assert_eq!(s.app.bps[0].place(), Some((src.as_str(), 14)));
    s.key(KeyCode::Char('c'));
    s.stops_at(14);
    // Names are readable and Swift's variables are there.
    assert_eq!(s.app.frames[0].name, "add(_:_:)");
    assert_eq!((s.var("a"), s.var("b"), s.app.bps[0].hits), (Some("0"), Some("10"), 1));
    assert!(s.app.status.starts_with("breakpoint"), "{}", s.app.status);
    let screen = s.screen();
    for expected in ["STOPPED", "▶     let sum = a + b", "a = 0  Int", "ƒ add()  main.swift:14  hit 1x", "○ stop on Swift Throw"] {
        assert!(screen.contains(expected), "screen lacks {expected:?}:\n{screen}");
    }
    s.key(KeyCode::Char('4'));
    let screen = s.screen();
    assert!(screen.contains(" ▶ add(_:_:)  main.swift:14") && screen.contains("main  main.swift:30"), "{screen}");

    // A line breakpoint with a condition, written in Swift.
    s.keys("6gd");
    s.wait("the function breakpoint to go", |a| a.bps.is_empty());
    s.keys("1e15\nBb == 20\n");
    s.wait("the conditional breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0);
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!((s.var("a"), s.var("b"), s.var("sum")), (Some("10"), Some("20"), Some("30")));

    // A watch expression.
    s.keys("wa + b\n");
    s.wait("the watch value", |a| a.watch.rows.first().is_some_and(|w| !w.value.is_empty()));
    assert_eq!(s.app.watch.rows[0].value, "30");

    // Step out to the top-level code. Its variables are globals, with Swift's summaries of them.
    s.key(KeyCode::Char('o'));
    s.wait("the return to main", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name == "main"));
    assert_eq!((s.shown_line(), s.var("n")), (30, Some("20")));
    s.select_var("Globals");
    s.key(KeyCode::Enter);
    s.wait("the globals", |a| a.vars.rows.iter().any(|v| v.name == "names"));
    assert_eq!((s.var("names"), s.var("ages"), s.var("total")), (Some("2 values"), Some("1 key/value pair"), Some("10")));
    s.select_var("p");
    s.key(KeyCode::Enter);
    s.wait("the fields of p", |a| a.vars.rows.iter().any(|v| v.name == "y"));
    assert_eq!((s.var("x"), s.var("y")), (Some("2"), Some("2")));

    // Changing a value. (LLDB cannot write Swift values directly; lldbf assigns instead.)
    s.select_var("total");
    s.key(KeyCode::Char('='));
    s.ctrl('u');
    s.keys("5\n");
    s.wait("the new value of total", |a| a.vars.rows.iter().any(|v| v.name == "total" && v.value == "5"));

    // The command line runs LLDB commands, also one that happens to be the name of a variable in scope.
    s.command("bt");
    s.wait("the backtrace", |a| a.console.iter().any(|(_, l)| l.contains("main.swift:30")));
    s.command("n");
    s.stops_at(31);
    assert!(!s.log().contains("not a valid command"), "{}", s.log());

    // Instructions instead of source, and back.
    s.key(KeyCode::Char('D'));
    s.wait("disassembly", |a| a.src.starts_with("asm:") && !a.lines().is_empty());
    assert!(s.screen().contains("disassembly"));
    // The arrow is on the instruction the program is at.
    let pc = s.app.lines()[s.shown_line() - 1].to_string();
    assert!(pc.starts_with("0x") && s.screen().contains(&format!("▶ {}", &pc[..20])), "{pc}");
    // And a step is one instruction, not a source line.
    let line = s.shown_line();
    s.key(KeyCode::Char('n'));
    s.wait("the next instruction", |a| a.state == State::Stopped && a.src.starts_with("asm:") && a.frames[a.frame].line != line);
    assert_eq!(s.shown_line(), line + 1);
    s.key(KeyCode::Char('D'));
    s.wait("source again", |a| a.src == a.cfg.cwd.clone() + "/main.swift");

    // Stop where a Swift error is thrown: the view is on the code that threw it.
    s.keys("6gd");
    s.wait("the breakpoint to go", |a| a.bps.is_empty());
    let throw = s.app.excs.iter().position(|e| e.label == "Swift Throw").unwrap();
    s.app.bp_list.select(Some(throw));
    s.keys(" c");
    s.wait("the throw", |a| a.state == State::Stopped && a.status == "Swift Throw");
    assert_eq!((s.shown_line(), s.app.frames[s.app.frame].name.as_str()), (19, "parse(_:)"));

    // Switched off again, the program runs to its end.
    s.keys(" c");
    s.wait("the exit", |a| a.state == State::Exited);
    assert_eq!(s.app.status, "exited with code 0");
    assert!(s.log().contains("caught empty") && s.log().contains("total 60 Point(x: 7, y: 2)"), "{}", s.log());

    // A breakpoint made in LLDB's console is listed, and survives into the next run,
    // although under this adapter a run is a new LLDB session.
    s.command("breakpoint set --name bump");
    s.wait("the console breakpoint", |a| a.bps.len() == 1 && a.bps[0].loc.is_some());
    assert!(matches!(&s.app.bps[0].kind, BpKind::Lldb(d) if d.starts_with("name = 'bump'")), "{:?}", s.app.bps[0].kind);
    s.key(KeyCode::Char('R'));
    s.wait("the stop in bump", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name.contains("bump")));
    assert_eq!((s.app.bps[0].kind.clone(), s.app.frames[0].line), (BpKind::Func("bump".into()), 8));
}

#[test]
fn types_into_a_swift_program() {
    if !available(true) {
        return;
    }
    let mut s = Session::with(Backend::LldbDap, "main.swift", MAIN_SWIFT, &["interactive"]);
    s.key(KeyCode::Char('c'));
    // It prints this and then waits for a line.
    s.wait("the program to reach its prompt", |a| a.console.iter().any(|(_, l)| l.contains("caught empty")));
    s.keys("Iworld\n");
    s.wait("the exit", |a| a.state == State::Exited);
    assert!(s.log().contains("hello world"), "{}", s.log());
}

#[test]
fn debugs_a_c_program_with_lldb_dap() {
    if !available(false) {
        return;
    }
    let mut s = Session::with(Backend::LldbDap, "demo.c", DEMO_C, &["one"]);
    assert_eq!(s.app.cursor + 1, 10, "cursor should sit on main");

    s.keys("e7\nbc");
    s.stops_at(7);
    assert_eq!(s.app.frames[0].name, "add");
    assert_eq!((s.var("a"), s.var("b"), s.var("sum"), s.app.bps[0].hits), (Some("0"), Some("10"), Some("10"), 1));
    s.keys("wa + b * 2\n");
    s.wait("the watch value", |a| a.watch.rows.first().is_some_and(|w| !w.value.is_empty()));
    assert_eq!(s.app.watch.rows[0].value, "20");

    // Back in main: open a struct, change a field, look at an array's memory.
    s.key(KeyCode::Char('o'));
    s.wait("the return to main", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name == "main"));
    s.select_var("p");
    s.key(KeyCode::Enter);
    s.wait("the fields of p", |a| a.vars.rows.iter().any(|v| v.name == "y"));
    s.select_var("y");
    s.key(KeyCode::Char('='));
    s.key(KeyCode::Backspace);
    s.keys("7\n");
    s.wait("the new value of p.y", |a| a.vars.rows.iter().any(|v| v.name == "y" && v.value == "7"));
    s.keys("8\n&nums\n");
    s.wait("memory", |a| a.mem.len() >= 8);
    assert_eq!(s.app.mem[..8], [10, 0, 0, 0, 20, 0, 0, 0]);

    // Break when `total` is written, with the line breakpoint switched off.
    s.select_var("total");
    s.key(KeyCode::Char('W'));
    s.wait("the data breakpoint", |a| a.bps.len() == 2 && a.bps[1].verified);
    assert_eq!(s.app.tab(), Tab::Breaks);
    s.key(KeyCode::Char(' '));
    s.wait("the line breakpoint to be off", |a| !a.bps[0].on);
    s.key(KeyCode::Char('c'));
    s.wait("the write to total", |a| a.state == State::Stopped && a.vars.rows.iter().any(|v| v.name == "total" && v.value == "10"));
    assert!(s.app.frames[0].name == "main", "{}", s.app.status);

    // Without it the program finishes; and it can be run again, which stops at the line breakpoint once that is back on.
    s.keys("jd");
    s.wait("the data breakpoint to go", |a| a.bps.len() == 1);
    s.keys("kc");
    s.wait("the exit", |a| a.state == State::Exited);
    assert_eq!(s.app.status, "exited with code 0");
    assert!(s.log().contains("total=100 p=(7,7) origin argc=2"), "{}", s.log());
    s.key(KeyCode::Char(' '));
    s.wait("the line breakpoint to be on", |a| a.bps[0].on);
    s.key(KeyCode::Char('R'));
    s.stops_at(7);
    assert!(s.app.bps[0].on && s.app.bps[0].id != 0);
}

#[test]
fn attaches_with_lldb_dap() {
    if available(false) {
        attach_and_detach(Backend::LldbDap);
    }
}

#[test]
fn breakpoints_with_hits_and_messages_with_lldb_dap() {
    if available(false) {
        hits_and_messages(Backend::LldbDap);
    }
}

#[test]
fn finds_moved_sources_with_lldb_dap() {
    if available(false) {
        moved_sources(Backend::LldbDap);
    }
}
