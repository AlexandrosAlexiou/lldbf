//! Every way a breakpoint can be made, changed and lost.

use std::fs;

use ratatui::crossterm::event::KeyCode;

use super::{Program, Session};
use crate::app::{App, Backend, BpKind, Config, State, Tab};

/// `add` is at lines 3-6, `helper` at 8-10, the loop at 14-18. Line 16 is blank on purpose.
const BP_C: &str = r#"#include <stdio.h>

static int add(int a, int b) {
    int sum = a + b;
    return sum;
}

static int helper(int x) {
    return x * 2;
}

int main(void) {
    int total = 0;
    for (int i = 0; i < 4; i++) {
        total = add(total, i);

        total = helper(total);
    }
    puts("done");
    printf("total=%d\n", total);
    return 0;
}
"#;

/// Reads a line, greets, then counts forever, reporting every fifth tick.
pub const LOOP_C: &str = r#"#include <stdio.h>
#include <unistd.h>

static long tick(long n) {
    usleep(20000);
    return n + 1;
}

int main(void) {
    long counter = 0;
    char name[64];
    if (fgets(name, sizeof name, stdin)) printf("hello %s", name);
    fflush(stdout);
    for (;;) {
        counter = tick(counter);
        if (counter % 5 == 0) {
            printf("tick %ld\n", counter);
            fflush(stdout);
        }
    }
}
"#;

const THROW_CPP: &str = r#"#include <cstdio>
#include <stdexcept>

static int risky(int n) {
    if (n == 2) throw std::runtime_error("two");
    return n;
}

int main() {
    int sum = 0;
    for (int i = 0; i < 4; i++) {
        try {
            sum += risky(i);
        } catch (const std::exception &e) {
            std::printf("caught %s\n", e.what());
        }
    }
    std::printf("sum=%d\n", sum);
    return 0;
}
"#;

#[test]
fn line_breakpoints() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    let src = s.program.src.clone();

    // Set from the source view; LLDB resolves it before the program runs.
    s.keys("e15\nb");
    s.wait("the breakpoint to exist in LLDB", |a| a.bps.len() == 1 && a.bps[0].id != 0);
    assert_eq!(s.app.bps[0].kind, BpKind::Line(src.clone(), 15));
    assert!(s.app.bps[0].verified && s.app.bps[0].on);
    assert_eq!(s.app.bp_on_line(14), Some(0));

    // It is hit on every pass through the loop, and counts.
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!((s.app.status.as_str(), s.var("i"), s.app.bps[0].hits), ("breakpoint", Some("0"), 1));
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!((s.var("i"), s.app.bps[0].hits), (Some("1"), 2));
    s.key(KeyCode::Char('6'));
    let screen = s.screen();
    assert!(screen.contains("● bp.c:15  hit 2x") && screen.contains("●  15 ▶"), "{screen}");

    // Switched off, it is passed by: the next stop is the other breakpoint.
    s.key(KeyCode::Char(' '));
    s.wait("the breakpoint to be off", |a| !a.bps[0].on);
    assert!(s.screen().contains("○  15"));
    s.keys("1e19\nbc");
    s.stops_at(19);
    assert_eq!(s.var("total"), Some("22"));

    // Running again keeps both, with their on/off state.
    s.key(KeyCode::Char('R'));
    s.stops_at(19);
    assert_eq!(s.app.bps.iter().map(|b| (b.on, b.hits)).collect::<Vec<_>>(), [(false, 0), (true, 1)]);

    // Switched on again from the list, it stops the next run.
    s.keys("6g ");
    s.wait("the breakpoint to be on", |a| a.bps[0].on);
    s.key(KeyCode::Char('R'));
    s.stops_at(15);

    // A breakpoint on a line without code moves to the next line that has some.
    s.keys("1e16\nb");
    s.wait("the breakpoint to move", |a| a.bps.iter().any(|b| b.kind == BpKind::Line(src.clone(), 17)));
    assert_eq!(s.app.bps.len(), 3);
    assert_eq!((s.app.bp_on_line(15), s.app.bp_on_line(16)), (None, Some(2)));

    // `b` on the line it moved to removes it; `d` in the list removes the first one.
    s.keys("e17\nb");
    s.wait("the moved breakpoint to go", |a| a.bps.len() == 2);
    s.keys("6gd");
    s.wait("the first breakpoint to go", |a| a.bps.len() == 1);
    assert_eq!(s.app.bps[0].kind, BpKind::Line(src, 19));

    // They are gone from LLDB too: the loop now runs through to the one that is left.
    s.key(KeyCode::Char('c'));
    s.stops_at(19);
    assert_eq!(s.var("total"), Some("22"));
}

#[test]
fn conditional_breakpoints() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    // `B` makes the breakpoint and asks for its condition in one go.
    s.keys("e15\nBi == 2\n");
    s.wait("the conditional breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0);
    assert_eq!(s.app.bps[0].cond, "i == 2");
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!(s.var("i"), Some("2"));
    let screen = s.screen();
    assert!(screen.contains("◆  15 ▶"), "{screen}");

    // Its condition can be edited in the list; the prompt starts from the current one.
    s.keys("6e");
    assert_eq!(s.app.prompt.as_ref().unwrap().buf, "i == 2");
    s.ctrl('u');
    s.keys("i == 3\n");
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!(s.var("i"), Some("3"));
    assert!(s.screen().contains("● bp.c:15  if i == 3"));

    // `B` on the line edits it as well. Emptied, the breakpoint stops every time again.
    s.keys("1B");
    assert_eq!(s.app.prompt.as_ref().unwrap().buf, "i == 3");
    s.ctrl('u');
    s.keys("\nR");
    s.stops_at(15);
    assert_eq!((s.var("i"), s.app.bps[0].cond.as_str(), s.app.bps.len()), (Some("0"), "", 1));
}

#[test]
fn function_breakpoints_stay_in_the_program() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    let src = s.program.src.clone();

    // System libraries have functions called `add` too. Ours is the one meant.
    s.keys("Fadd\n");
    s.wait("the function breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0 && a.bps[0].loc.is_some());
    assert_eq!(s.app.bps[0].kind, BpKind::Func("add".into()));
    assert_eq!(s.app.bps[0].place(), Some((src.as_str(), 4)));
    assert_eq!(s.app.tab(), Tab::Breaks);
    assert!(s.screen().contains("ƒ add()  bp.c:4"));
    s.key(KeyCode::Char('c'));
    s.stops_at(4);
    assert_eq!((s.app.frames[0].name.as_str(), s.app.frames[0].path.as_deref()), ("add", Some(src.as_str())));
    assert_eq!((s.var("b"), s.app.bps[0].hits), (Some("0"), 1));

    // A condition on it is an LLDB expression, and LLDB keeps it.
    s.keys("eb == 2\n");
    s.wait("the condition to reach LLDB", |a| a.bps[0].cond == "b == 2");
    s.key(KeyCode::Char('c'));
    s.stops_at(4);
    assert_eq!(s.var("b"), Some("2"));

    // The gutter shows it on the function's first line, and `b` there removes it.
    s.key(KeyCode::Char('1'));
    assert_eq!(s.app.bp_on_line(3), Some(0));
    s.keys("e4\nb");
    s.wait("the function breakpoint to go", |a| a.bps.is_empty());
    s.key(KeyCode::Char('c'));
    s.wait("the program to finish", |a| a.state == State::Exited);

    // A function the program does not have is looked for everywhere: here, in the C library.
    s.keys("Fputs\n");
    s.wait("the library breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0);
    s.key(KeyCode::Char('R'));
    s.wait("the stop in puts", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name.contains("puts")));
    // puts has no source, so the source pane shows its caller.
    assert_eq!((s.app.frame > 0, s.shown_line()), (true, 19));
}

#[test]
fn console_breakpoints_are_listed_and_managed() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    let src = s.program.src.clone();
    s.command("breakpoint set --file bp.c --line 5");
    s.command("breakpoint set --name helper");
    s.wait("both console breakpoints", |a| a.bps.len() == 2 && a.bps.iter().all(|b| b.loc.is_some()));
    assert!(matches!(&s.app.bps[0].kind, BpKind::Lldb(d) if d.starts_with("file = 'bp.c', line = 5")), "{:?}", s.app.bps[0].kind);
    assert_eq!(s.app.bps[1].kind, BpKind::Lldb("name = 'helper'".into()));
    assert_eq!((s.app.bps[0].place(), s.app.bps[1].place()), (Some((src.as_str(), 5)), Some((src.as_str(), 9))));

    // They show in the list and in the gutter like any other.
    s.key(KeyCode::Char('6'));
    let screen = s.screen();
    assert!(screen.contains("● bp.c:5") && screen.contains("ƒ helper()  bp.c:9") && screen.contains("●   5 ") && screen.contains("●   9 "), "{screen}");

    // Both stop the program.
    s.key(KeyCode::Char('c'));
    s.stops_at(5);
    s.key(KeyCode::Char('c'));
    s.stops_at(9);
    assert_eq!(s.app.bps.iter().map(|b| b.hits).collect::<Vec<_>>(), [1, 1]);

    // Switched off from the list, the first one no longer does; and running again keeps all of this.
    s.keys("g ");
    s.wait("the console breakpoint to be off", |a| !a.bps[0].on);
    s.key(KeyCode::Char('R'));
    s.stops_at(9);
    assert_eq!((s.app.bps.len(), s.app.bps[0].on), (2, false));

    // What the console does to them shows up here.
    let (first, second) = (s.app.bps[0].id, s.app.bps[1].id);
    s.command(&format!("breakpoint enable {first}"));
    s.command(&format!("breakpoint modify --condition 'x > 5' {second}"));
    s.wait("the console's changes", |a| a.bps[0].on && a.bps[1].cond == "x > 5");
    s.key(KeyCode::Char('c'));
    s.stops_at(5);
    s.command(&format!("breakpoint delete {first}"));
    s.wait("the deleted breakpoint to go", |a| a.bps.len() == 1);
    s.key(KeyCode::Char('c'));
    s.stops_at(9);
    assert_eq!(s.var("x"), Some("11"));

    // Deleting in the list deletes it in LLDB.
    s.keys("6gd");
    s.wait("the last breakpoint to go", |a| a.bps.is_empty());
    s.key(KeyCode::Char('c'));
    s.wait("the program to finish", |a| a.state == State::Exited);
    assert!(s.log().contains("total=22"), "{}", s.log());

    // The console outlives the program: a breakpoint made now stops the next run.
    s.command("breakpoint set --name main");
    s.wait("the breakpoint on main", |a| a.bps.len() == 1);
    s.key(KeyCode::Char('R'));
    s.stops_at(13);
}

#[test]
fn run_to_cursor_leaves_no_breakpoint_behind() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    // From before the program runs, and from a stop.
    s.keys("e15\nu");
    s.stops_at(15);
    assert_eq!(s.var("i"), Some("0"));
    s.keys("e19\nu");
    s.stops_at(19);
    assert!(s.app.bps.is_empty(), "{:?}", s.app.bps.iter().map(|b| &b.kind).collect::<Vec<_>>());
}

#[test]
fn instruction_breakpoints_in_disassembly() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    s.keys("e9\nbc");
    s.stops_at(9);

    // In the instruction view, break two instructions further on; then drop the line breakpoint.
    s.key(KeyCode::Char('D'));
    s.wait("disassembly", |a| a.src.starts_with("asm:") && !a.lines().is_empty());
    s.keys("jjb");
    s.wait("the instruction breakpoint", |a| a.bps.len() == 2 && a.bps[1].id != 0);
    assert!(matches!(&s.app.bps[1].kind, BpKind::Addr(a) if a.starts_with("0x")));
    let target = s.app.cursor;
    assert_eq!(s.app.bp_on_line(target), Some(1));
    s.key(KeyCode::Char('6'));
    assert!(s.screen().contains("● at 0x"));
    s.keys("gd");
    s.wait("the line breakpoint to go", |a| a.bps.len() == 1);
    s.keys("1c");
    s.wait("the stop on the instruction", |a| a.state == State::Stopped && a.src.starts_with("asm:") && a.cursor == target);
    assert_eq!(s.app.status, "breakpoint");

    // An address means nothing in the next run: the breakpoint is dropped and the program runs through.
    s.key(KeyCode::Char('D'));
    s.wait("source again", |a| a.src == a.cfg.cwd.clone() + "/bp.c");
    s.key(KeyCode::Char('R'));
    s.wait("the program to finish", |a| a.state == State::Exited);
    assert!(s.app.bps.is_empty());
}

#[test]
fn breakpoints_follow_a_rebuild() {
    let mut s = Session::new("bp.c", BP_C, &[]);
    s.keys("e5\nbFhelper\n");
    s.wait("both breakpoints", |a| a.bps.len() == 2 && a.bps.iter().all(|b| b.id != 0));
    s.key(KeyCode::Char('c'));
    s.stops_at(5);
    s.key(KeyCode::Char('c'));
    s.stops_at(9);

    // Three lines are added above helper, and the program is rebuilt while the debugger stays open.
    s.program.rebuild(&BP_C.replace("static int helper", "// moved\n// down\n// a bit\nstatic int helper"));
    s.key(KeyCode::Char('R'));
    s.stops_at(5);
    s.key(KeyCode::Char('c'));
    // The function breakpoint is where the function went, and the source on screen is the new text.
    s.stops_at(12);
    assert_eq!(s.app.frames[0].name, "helper");
    assert_eq!(s.app.lines()[11].to_string().trim(), "return x * 2;");
    assert_eq!(s.app.bps[1].place().map(|p| p.1), Some(12));
    assert!(s.screen().contains("// moved"));
}

#[test]
fn exception_switches() {
    let mut s = Session::new("throw.cpp", THROW_CPP, &[]);
    // The adapter offers two switches for C++; "on throw" starts switched on.
    assert_eq!(s.app.excs.iter().map(|e| (e.label.as_str(), e.on)).collect::<Vec<_>>(), [("C++: on throw", true), ("C++: on catch", false)]);
    s.key(KeyCode::Char('c'));
    s.wait("the throw", |a| a.state == State::Stopped && a.status == "C++: on throw");
    // The view is on our code that threw, not inside the C++ runtime.
    assert_eq!((s.app.frames[0].name.as_str(), s.shown_line()), ("__cxa_throw", 5));
    // Exception breakpoints are LLDB breakpoints too, but they are shown as the switches, not as entries.
    assert!(s.app.bps.is_empty());
    s.key(KeyCode::Char('6'));
    let screen = s.screen();
    assert!(screen.contains("◉ stop on C++: on throw") && screen.contains("○ stop on C++: on catch"), "{screen}");

    // Off: the exception is thrown and caught without a stop.
    s.keys("g c");
    assert!(!s.app.excs[0].on);
    s.wait("the program to finish", |a| a.state == State::Exited);
    assert!(s.log().contains("caught two") && s.log().contains("sum=4"), "{}", s.log());

    // "On catch" stops where the exception lands.
    s.keys("j R");
    assert!(s.app.excs[1].on);
    s.wait("the catch", |a| a.state == State::Stopped && a.status == "C++: on catch");
    assert_eq!(s.app.frames[s.app.frame].name, "main");
    assert!(s.app.bps.is_empty());
}

#[test]
fn breakpoints_given_on_the_command_line() {
    let program = Program::build("bp.c", BP_C);
    let args = ["-b".to_string(), format!("{}:15", program.src), "--break".into(), "helper".into(), program.exe.clone(), "one".into(), "-x".into()];
    let (cfg, bps) = crate::parse(args.into_iter()).unwrap().unwrap();
    assert_eq!(cfg.args, ["one", "-x"]);
    let mut s = Session::start(program, cfg, bps);
    s.wait("the program to load", |a| a.state == State::Ready && a.bps.len() == 2 && a.bps.iter().all(|b| b.id != 0 && b.verified));
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    s.key(KeyCode::Char('c'));
    s.stops_at(9);
}

#[test]
fn breakpoints_set_while_the_program_runs() {
    let lines = |a: &crate::app::App, start: &str| a.console.iter().filter(|(_, l)| l.starts_with(start)).count();
    let launches = |a: &crate::app::App| lines(a, "Launched process");
    let mut s = Session::new("loop.c", LOOP_C, &[]);
    s.key(KeyCode::Char('c'));
    s.wait("the launch", |a| launches(a) == 1);

    // The program is waiting for a line on its input; `I` supplies one.
    s.keys("Iworld\n");
    s.wait("the greeting", |a| a.console.iter().any(|(_, l)| l.contains("hello world")));
    assert_eq!(s.app.state, State::Running);

    // A breakpoint placed now is armed at once.
    s.keys("e6\nb");
    s.stops_at(6);
    assert_eq!(s.app.status, "breakpoint");

    // Pausing, by key or by Ctrl-C, shows our own code although the program sits in a system call.
    // (Each time the program is first seen to be ticking again, so the pause meets a running program.)
    s.keys("bc");
    assert!(s.app.bps.is_empty() && s.app.state == State::Running);
    let ticks = lines(&s.app, "tick");
    s.wait("the program to tick", |a| lines(a, "tick") > ticks);
    s.key(KeyCode::Char('p'));
    s.wait("the pause", |a| a.state == State::Stopped);
    assert_eq!(s.app.frames[s.app.frame].path.as_deref(), Some(s.program.src.as_str()), "{}", s.app.status);
    s.key(KeyCode::Char('c'));
    let ticks = lines(&s.app, "tick");
    s.wait("the program to tick again", |a| lines(a, "tick") > ticks);
    s.ctrl('c');
    s.wait("the second pause", |a| a.state == State::Stopped);
    assert!(s.app.frames.len() > 1);

    // Running a stopped program again starts it afresh: it asks for its input once more.
    s.key(KeyCode::Char('R'));
    s.wait("the second launch", |a| launches(a) == 2);
    s.keys("Iagain\n");
    s.wait("the second greeting", |a| a.console.iter().any(|(_, l)| l.contains("hello again")));
    assert_eq!(s.app.state, State::Running);
}

/// Stopping only from the Nth hit on, and printing instead of stopping.
pub fn hits_and_messages(backend: Backend) {
    let mut s = Session::with(backend, "bp.c", BP_C, &[]);
    s.keys("e15\nH3\n");
    s.wait("the breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0);
    s.keys("e9\nLx is {x}!\n");
    s.wait("the message", |a| a.bps.len() == 2 && a.bps[1].id != 0);
    let printed = |s: &Session| s.app.console.iter().filter(|(_, l)| l.contains("x is ")).map(|(_, l)| l.trim().to_string()).collect::<Vec<_>>();

    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!(s.var("i"), Some("2"));
    assert_eq!(printed(&s), ["x is 0!", "x is 1!"]);
    s.key(KeyCode::Char('6'));
    let screen = s.screen();
    assert!(screen.contains("● bp.c:15  from hit 3  hit 3x") && screen.contains("◇ bp.c:9  prints x is {x}!") && screen.contains("◆  15 ▶"), "{screen}");

    // A later change to the breakpoints of the file does not start the count over.
    s.keys("1e20\nb");
    s.wait("the third breakpoint", |a| a.bps.len() == 3 && a.bps[2].id != 0);
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!(s.var("i"), Some("3"));

    // Running again does.
    s.key(KeyCode::Char('R'));
    s.wait("the second run", |a| a.state == State::Stopped && a.vars.rows.iter().any(|v| v.name == "i" && v.value == "2"));
    assert_eq!((s.shown_line(), printed(&s).len()), (15, 5));

    // The same for a function, in every run; other kinds of breakpoint print nothing.
    s.keys("6gdgdgd");
    s.wait("the breakpoints to go", |a| a.bps.is_empty());
    s.keys("Fadd\n");
    s.wait("the function breakpoint", |a| a.bps.len() == 1 && a.bps[0].id != 0 && a.bps[0].loc.is_some());
    s.keys("L");
    assert!(s.app.prompt.is_none() && s.app.msg.starts_with("only a breakpoint on a source line"));
    s.keys("H2\n");
    s.wait("the change to be made", |a| a.bps[0].from_hit == 2);
    for _ in 0..2 {
        s.key(KeyCode::Char('R'));
        s.wait("the second call of add", |a| a.state == State::Stopped && a.vars.rows.iter().any(|v| v.name == "b" && v.value == "1"));
        assert_eq!((s.shown_line(), s.app.bps[0].from_hit), (4, 2));
    }
    // Back to every hit.
    s.keys("H");
    s.ctrl('u');
    s.keys("\n");
    s.wait("the change to be made", |a| a.bps[0].from_hit == 0);
    s.key(KeyCode::Char('R'));
    s.wait("the first call of add", |a| a.state == State::Stopped && a.vars.rows.iter().any(|v| v.name == "b" && v.value == "0"));

    // Data: from the second pass on, `total` goes 1, 2, 4, 8, 11, 22. (In the first it is written, but stays 0.)
    s.key(KeyCode::Char('c'));
    s.wait("the second call of add", |a| a.state == State::Stopped && a.vars.rows.iter().any(|v| v.name == "b" && v.value == "1"));
    s.keys("6gd");
    s.wait("the function breakpoint to go", |a| a.bps.is_empty());
    s.key(KeyCode::Char('o'));
    s.wait("the return to main", |a| a.state == State::Stopped && a.frames.first().is_some_and(|f| f.name == "main"));
    s.select_var("total");
    s.keys("W");
    s.wait("the data breakpoint", |a| a.bps.len() == 1 && a.bps[0].verified);
    s.keys("H2\nc");
    let total = |a: &App, value: &str| a.state == State::Stopped && a.vars.rows.iter().any(|v| v.name == "total" && v.value == value);
    s.wait("the second change", |a| a.state == State::Stopped);
    assert!(total(&s.app, "2"), "total = {:?}", s.var("total"));
    s.keys("Btotal == 11\nH");
    s.ctrl('u');
    s.keys("\nc");
    s.wait("the change to 11", |a| a.state == State::Stopped);
    assert!(total(&s.app, "11"), "total = {:?}", s.var("total"));
}

#[test]
fn breakpoints_with_hits_and_messages() {
    hits_and_messages(Backend::CodeLldb);
}

/// Sources that are not where they were when the program was built.
pub fn moved_sources(backend: Backend) {
    let program = Program::build("bp.c", BP_C);
    let old = program.dir.to_string_lossy().into_owned();
    let new = format!("{old}/moved");
    fs::create_dir(&new).unwrap();
    fs::rename(&program.src, format!("{new}/bp.c")).unwrap();
    let args = ["--map".to_string(), format!("{old}={new}"), "-b".into(), format!("{new}/bp.c:15"), "-b".into(), "helper".into(), program.exe.clone()];
    let (cfg, bps) = crate::parse(args.into_iter()).unwrap().unwrap();
    let src = format!("{new}/bp.c");

    let mut s = Session::start(program, Config { backend, ..cfg }, bps);
    s.wait("main", |a| a.state == State::Ready && !a.src.is_empty() && a.bps.iter().all(|b| b.id != 0 && b.verified));
    assert!(s.app.src == src && s.screen().contains("int main(void) {"), "{}", s.screen());
    // Breakpoints are found by their new path, and shown at it.
    assert_eq!(s.app.bps.iter().map(|b| b.place()).collect::<Vec<_>>(), [Some((src.as_str(), 15)), Some((src.as_str(), 9))]);
    s.key(KeyCode::Char('c'));
    s.stops_at(15);
    assert_eq!(s.app.src, src);
    assert!(s.screen().contains("●  15 ▶"), "{}", s.screen());
    s.key(KeyCode::Char('c'));
    s.stops_at(9);
    assert_eq!(s.app.src, src);
}

#[test]
fn finds_moved_sources() {
    moved_sources(Backend::CodeLldb);
}
