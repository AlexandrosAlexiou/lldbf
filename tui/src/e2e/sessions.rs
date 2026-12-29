//! Whole debugging sessions: stepping, data, the console, and the ways of starting and ending.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use ratatui::crossterm::event::KeyCode;

use super::breakpoints::LOOP_C;
use super::{Program, Session};
use crate::app::{Backend, BpKind, Config, State, Tab};

pub const DEMO_C: &str = r#"#include <stdio.h>

typedef struct Point { int x, y; const char *name; } Point;

static int add(int a, int b) {
    int sum = a + b;
    return sum;
}

int main(int argc, char **argv) {
    Point p = { 1, 2, "origin" };
    int nums[4] = { 10, 20, 30, 40 };
    int total = 0;
    for (int i = 0; i < 4; i++) {
        total = add(total, nums[i]);
        p.x += i;
    }
    printf("total=%d p=(%d,%d) %s argc=%d\n", total, p.x, p.y, p.name, argc);
    return total > 0 ? 0 : 1;
}
"#;

const DEMO_RS: &str = r#"fn add(a: i32, b: i32) -> i32 {
    let sum = a + b;
    sum
}

fn main() {
    let nums = vec![10, 20, 30, 40];
    let mut total = 0;
    for n in &nums {
        total = add(total, *n);
    }
    let name = String::from("origin");
    println!("total={total} {name}");
    if std::env::args().count() > 1 {
        panic!("boom");
    }
}
"#;

const THREADS_CPP: &str = r#"#include <cstdio>
#include <map>
#include <string>
#include <thread>
#include <vector>

static void work(int id, std::vector<int> *out) {
    out->push_back(id * 10);
}

int main() {
    std::vector<int> results;
    std::map<std::string, int> ages{{"ada", 36}};
    std::thread worker(work, 7, &results);
    worker.join();
    std::printf("%d %zu\n", results[0], ages.size());
    return 0;
}
"#;

#[test]
fn debugs_a_c_program() {
    let mut s = Session::new("demo.c", DEMO_C, &["one"]);

    // Before running: the program is loaded and main is on screen.
    assert!(s.app.src.ends_with("demo.c"));
    assert_eq!(s.app.cursor + 1, 10, "cursor should sit on main");
    assert!(s.screen().contains("READY"));

    // Go to line 7 (`return sum;`) and set a breakpoint.
    s.keys("e7\nb");
    assert_eq!(s.app.bps[0].kind, BpKind::Line(s.app.src.clone(), 7));
    // The mouse does the same: a click in the gutter of line 7 removes it, another puts it back.
    s.screen();
    let gutter = (s.app.areas[0].x, s.app.areas[0].y + (6 - s.app.top) as u16);
    s.click(gutter.0, gutter.1);
    assert!(s.app.bps.is_empty());
    s.click(gutter.0, gutter.1);
    assert_eq!(s.app.bps[0].kind, BpKind::Line(s.app.src.clone(), 7));
    // And a click on a tab label opens that tab.
    let watch_tab = s.app.tab_hits.iter().find(|(_, tab)| *tab == Tab::Watch).unwrap().0;
    s.click(watch_tab.x, watch_tab.y);
    assert_eq!((s.app.tabs[1], s.app.focus), (Tab::Watch, 1));
    s.keys("21");

    s.key(KeyCode::Char('c'));
    s.stops_at(7);
    assert_eq!(s.app.frames[0].name, "add");
    assert_eq!((s.var("a"), s.var("b"), s.var("sum")), (Some("0"), Some("10"), Some("10")));
    let screen = s.screen();
    for expected in ["STOPPED", "breakpoint", "▶     return sum;", "● ", "a = 0", "sum = 10", " ▶ add", "main  demo.c:15"] {
        assert!(screen.contains(expected), "screen lacks {expected:?}:\n{screen}");
    }

    // Hex display on and off.
    s.key(KeyCode::Char('x'));
    assert!(s.screen().contains("b = 0xa"));
    s.key(KeyCode::Char('x'));
    assert!(s.screen().contains("b = 10"));

    // A watch expression is evaluated in the selected frame.
    s.keys("wa + b * 2\n");
    s.wait("the watch value", |a| a.watch.rows.first().is_some_and(|w| !w.value.is_empty()));
    assert_eq!(s.app.watch.rows[0].value, "20");

    // Selecting the caller's frame shows the caller's variables.
    s.keys("4j");
    s.wait("main's locals", |a| a.vars.rows.iter().any(|v| v.name == "total"));
    assert_eq!((s.app.cursor + 1, s.var("total")), (15, Some("0")));

    // Step out; back in main the struct can be opened and edited.
    s.key(KeyCode::Char('o'));
    s.wait("the return to main", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name == "main"));
    s.select_var("p");
    s.key(KeyCode::Enter);
    s.wait("the fields of p", |a| a.vars.rows.iter().any(|v| v.name == "y"));
    assert_eq!(s.var("y"), Some("2"));
    s.select_var("y");
    s.key(KeyCode::Char('='));
    s.key(KeyCode::Backspace);
    s.keys("7\n");
    s.wait("the new value of p.y", |a| a.vars.rows.iter().any(|v| v.name == "y" && v.value == "7"));

    // Step over the assignment: `total` changes and is marked as changed, `argc` is not; p stays open.
    s.key(KeyCode::Char('n'));
    s.stops_at(16);
    let changed = |name: &str| s.app.vars.rows.iter().find(|v| v.name == name).unwrap().changed;
    assert!(changed("total") && !changed("argc"));
    assert_eq!((s.var("total"), s.var("y")), (Some("10"), Some("7")));

    // Step on to the next call, and into it.
    // (Whether the loop header gets a stop of its own depends on the compiler.)
    while s.app.frames[0].line != 15 {
        s.key(KeyCode::Char('n'));
        s.wait("a step", |a| a.state == State::Stopped);
    }
    s.key(KeyCode::Char('s'));
    s.wait("the step into add", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name == "add"));
    assert_eq!(s.var("b"), Some("20"));
    // Stepping out is cut short by the breakpoint inside add; the second attempt gets back to main.
    s.key(KeyCode::Char('o'));
    s.stops_at(7);
    assert_eq!(s.app.status, "breakpoint");
    // Typed into the command line, `o` steps out as well.
    s.command("o");
    s.stops_at(15);
    assert!(!s.log().contains("not a valid command"), "{}", s.log());

    // The LLDB command line; a command may change the program, and the panes follow.
    s.command("expr total = 50");
    s.wait("the command's effect", |a| a.vars.rows.iter().any(|v| v.name == "total" && v.value == "50"));
    assert!(s.log().contains("(lldb) expr total = 50") && s.log().contains("(int)"), "{}", s.log());
    s.command("expr total = 10");
    s.wait("the value put back", |a| a.vars.rows.iter().any(|v| v.name == "total" && v.value == "10"));

    // Memory of the array: four little-endian ints.
    s.keys("8\n&nums\n");
    s.wait("memory", |a| !a.mem.is_empty());
    assert_eq!(s.app.mem[..8], [10, 0, 0, 0, 20, 0, 0, 0]);
    assert!(s.screen().contains("0a 00 00 00 14 00 00 00"));
    // `m` on a variable shows that variable's memory.
    s.select_var("p");
    s.key(KeyCode::Char('m'));
    s.wait("the memory of p", |a| a.mem_expr == "p" && a.mem.len() >= 8 && a.mem[..8] == [1, 0, 0, 0, 7, 0, 0, 0]);
    assert_eq!(s.app.tab(), Tab::Memory);

    // Disassembly on: the same frame is now shown as instructions. And off again.
    s.key(KeyCode::Char('D'));
    s.wait("disassembly", |a| a.src.starts_with("asm:") && !a.lines().is_empty());
    assert!(s.screen().contains("disassembly"));
    s.key(KeyCode::Char('D'));
    s.wait("source again", |a| a.src.ends_with("demo.c"));

    // Break when `total` is written, with the line breakpoint switched off: the next stop is the assignment.
    s.select_var("total");
    s.key(KeyCode::Char('W'));
    s.wait("the data breakpoint", |a| a.bps.len() == 2 && a.bps[1].verified);
    assert!(matches!(s.app.bps[1].kind, BpKind::Data(..)) && s.app.tab() == Tab::Breaks);
    s.key(KeyCode::Char(' '));
    s.wait("the line breakpoint to be off", |a| !a.bps[0].on);
    s.key(KeyCode::Char('c'));
    s.wait("the write to total", |a| a.state == State::Stopped && a.status == "data breakpoint");
    assert_eq!(s.var("total"), Some("30"));
    assert!(s.screen().contains("◆ write to"));

    // Remove it and let the program finish.
    s.keys("jd");
    s.wait("the data breakpoint to go", |a| a.bps.len() == 1);
    s.keys("kc");
    s.wait("the exit", |a| a.state == State::Exited);
    assert_eq!(s.app.status, "exited with code 0");
    assert!(s.log().contains("total=100 p=(7,7) origin argc=2"), "{}", s.log());
    assert!(s.screen().contains("EXITED"));

    // `c` runs an exited program again; with the breakpoint back on it stops there.
    s.key(KeyCode::Char(' '));
    s.wait("the line breakpoint to be on", |a| a.bps[0].on);
    s.key(KeyCode::Char('c'));
    s.stops_at(7);
}

#[test]
fn debugs_a_rust_program() {
    let mut s = Session::new("demo.rs", DEMO_RS, &["panic-please"]);
    assert!(s.app.cfg.rust, "the binary should be recognised as Rust");
    assert_eq!(s.app.cursor + 1, 6, "cursor should sit on fn main, not on the C entry shim");
    // Rust programs get a switch for panics.
    assert!(s.app.excs.iter().any(|e| e.label == "Rust: on panic" && e.on));

    // `n` on a program that is not running yet runs to main.
    s.key(KeyCode::Char('n'));
    s.stops_at(6);
    assert!(s.app.frames[0].name.ends_with("main") && s.app.frame == 0 && s.app.src.ends_with("demo.rs"));

    // A conditional breakpoint inside the loop stops only on the pass that satisfies it.
    s.keys("e10\nBtotal == 30\nc");
    s.stops_at(10);
    assert_eq!((s.app.status.as_str(), s.var("total")), ("breakpoint", Some("30")));

    // Run to the cursor: line 12, after the loop.
    s.keys("e12\nu");
    s.stops_at(12);
    assert_eq!(s.var("total"), Some("100"));
    // Rust's formatters are loaded: a Vec shows its length, not raw pointers.
    let nums = s.var("nums").unwrap();
    assert!(nums.contains('4'), "nums = {nums}");

    // The panic stops the program, and the view is on our own code rather than inside std.
    s.key(KeyCode::Char('c'));
    s.wait("the panic", |a| a.state == State::Stopped && a.status == "Rust: on panic");
    assert!(s.app.frame > 0 && s.app.src.ends_with("demo.rs"));
    assert_eq!(s.shown_line(), 15);
    assert!(s.log().contains("boom"), "{}", s.log());
    // LLDB itself knows no Rust and would say so at the first stop. With Rust's formatters loaded that
    // warning ("inspection of frame variables will be limited") is wrong here, so it is not shown.
    assert!(!s.log().contains("no plugin for the language") && !s.log().contains("settings set"), "{}", s.log());
}

const CELLS_RS: &str = r#"use std::cell::RefCell;

struct Inner { id: i32, tags: RefCell<Vec<i32>> }

fn main() {
    let free = RefCell::new(10);
    let read = RefCell::new(11);
    let (first, _second) = (read.borrow(), read.borrow());
    let written = RefCell::new(Inner { id: 7, tags: RefCell::new(vec![1, 2, 3]) });
    let writer = written.borrow_mut();
    println!("{} {} {}", free.borrow(), first, writer.id + writer.tags.borrow().len() as i32);
}
"#;

#[test]
fn shows_what_is_in_a_rust_refcell() {
    let mut s = Session::new("cells.rs", CELLS_RS, &[]);
    s.keys("e11\nbc");
    s.stops_at(11);
    let shown = |s: &Session, name: &str| s.var(name).unwrap_or("missing").to_string();
    assert_eq!(["free", "read", "first", "written", "writer"].map(|n| shown(&s, n)), ["borrow=0", "borrow=2", "borrow=2", "borrow_mut=1", "borrow_mut=1"]);
    for (name, value) in [("free", "10"), ("first", "11")] {
        s.select_var(name);
        s.key(KeyCode::Enter);
        s.wait("its content", |a| a.vars.rows.iter().any(|v| v.name == "value"));
        assert_eq!(shown(&s, "value"), value, "in {name}");
        s.key(KeyCode::Enter);
    }
    // A cell within a cell.
    s.key(KeyCode::Char('w'));
    s.ctrl('u');
    s.keys("writer.value.tags\n");
    s.wait("the inner cell", |a| a.watch.rows.first().is_some_and(|w| !w.value.is_empty()));
    assert_eq!(s.app.watch.rows[0].value, "borrow=0");
}

#[test]
fn breaks_on_main_of_a_rust_program() {
    let mut s = Session::new("demo.rs", DEMO_RS, &[]);
    s.keys("Fmain\n");
    s.wait("the breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0 && a.bps[0].loc.is_some());
    // The program's own main, not the C function of that name that calls it.
    s.key(KeyCode::Char('c'));
    s.wait("the stop in main", |a| a.state == State::Stopped);
    assert_eq!((s.app.bps[0].kind.clone(), s.app.frame, s.shown_line()), (BpKind::Func("main".into()), 0, 6));
    assert_eq!((s.app.bps[0].place().unwrap().1, s.app.bps[0].hits), (6, 1));
    assert!(s.app.src.ends_with("demo.rs"));
    s.key(KeyCode::Char('c'));
    s.wait("the exit", |a| a.state == State::Exited);
}

#[test]
fn debugs_a_threaded_cpp_program() {
    let mut s = Session::new("threads.cpp", THREADS_CPP, &[]);
    s.keys("e8\nbc");
    s.stops_at(8);
    // Stopped on the worker thread, which is the one selected.
    assert!(s.app.threads.len() >= 2, "{:?}", s.app.threads);
    let worker = s.app.thread;
    assert_eq!(s.app.threads[s.app.thread_list.selected().unwrap()].0, worker);
    assert_eq!((s.app.frames[0].name.contains("work"), s.var("id")), (true, Some("7")));

    // The other thread is main; its stack and variables replace the worker's.
    let main_row = s.app.threads.iter().position(|t| t.0 != worker).unwrap();
    s.key(KeyCode::Char('5'));
    s.app.thread_list.select(Some(if main_row == 0 { 1 } else { main_row - 1 }));
    s.key(KeyCode::Char(if main_row == 0 { 'k' } else { 'j' }));
    s.wait("main's stack", |a| a.thread != worker && a.frames.iter().any(|f| f.name == "main"));
    // It is waiting in join, or not even done starting the worker, which leaves the view on the library's code.
    let main_frame = s.app.frames.iter().position(|f| f.name == "main").unwrap();
    if s.app.frame != main_frame {
        s.key(KeyCode::Char('4'));
        s.app.stack.select(Some(main_frame - 1));
        s.key(KeyCode::Char('j'));
        s.wait("main's variables", |a| a.frame == main_frame && a.vars.rows.iter().any(|v| v.name == "ages"));
    }
    assert!([14, 15].contains(&s.shown_line()), "line {}", s.shown_line());
    // Standard containers are summarised.
    let ages = s.var("ages").unwrap();
    assert!(ages.contains("size=1"), "ages = {ages}");

    s.key(KeyCode::Char('c'));
    s.wait("the exit", |a| a.state == State::Exited);
    assert!(s.log().contains("70 1"), "{}", s.log());
}

/// A process that is killed when the test is over, however it ends.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn attaches_to_a_running_process_and_detaches() {
    attach_and_detach(Backend::CodeLldb);
}

pub fn attach_and_detach(backend: Backend) {
    let program = Program::build("loop.c", LOOP_C);
    let mut child = Child(Command::new(&program.exe).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    // Once it has greeted us it is in its loop.
    child.0.stdin.take().unwrap().write_all(b"x\n").unwrap();
    // (The reader is kept: a closed pipe would kill the process at its next line of output.)
    let (mut output, mut greeting) = (BufReader::new(child.0.stdout.take().unwrap()), String::new());
    output.read_line(&mut greeting).unwrap();
    assert_eq!(greeting, "hello x\n");

    let cfg = Config { pid: Some(child.0.id() as u64), backend, ..program.config(&[]) };
    let mut s = Session::start(program, cfg, Vec::new());
    s.wait("the attach", |a| a.state == State::Stopped && !a.frames.is_empty());
    // It was caught somewhere inside usleep; the view is on our loop.
    assert_eq!(s.app.frames[s.app.frame].path.as_deref(), Some(s.program.src.as_str()), "{}", s.app.status);
    assert!(s.screen().contains(&format!("pid {}", child.0.id())));
    s.keys("e6\nbc");
    s.stops_at(6);
    assert!(s.var("n").is_some());

    // Quitting lets the process go on living, with the breakpoint taken out of it.
    drop(s);
    std::thread::sleep(Duration::from_millis(500));
    assert!(child.0.try_wait().unwrap().is_none(), "the process should survive the debugger");
}

#[test]
fn reports_a_program_that_cannot_be_started() {
    let program = Program::build("demo.c", DEMO_C);
    let cfg = Config { program: program.dir.join("missing").to_string_lossy().into_owned(), ..program.config(&[]) };
    let mut s = Session::start(program, cfg, Vec::new());
    s.wait("the failure", |a| a.state == State::Exited);
    assert!(s.app.status.starts_with("failed to start"), "{}", s.app.status);
    assert!(s.screen().contains("EXITED"));
}

#[test]
fn quitting_from_the_console() {
    let mut s = Session::new("demo.c", DEMO_C, &[]);
    s.command("quit");
    assert!(s.app.quit);
}
