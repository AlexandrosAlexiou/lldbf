# lldbf

**LLDB Frontend**: a terminal UI debugger for C, C++, Objective-C, Rust and Swift. Other compiled
languages can be stepped through, without their variables; see [Languages](#languages).

> **This is a fork of [CodeLLDB](https://github.com/vadimcn/codelldb) by Vadim Chugunov** (v1.12.3,
> MIT license). CodeLLDB is a debugger extension for VS Code. lldbf keeps its debug adapter and LLDB
> bindings, extends them, and replaces the VS Code extension with a terminal frontend built on
> [ratatui](https://ratatui.rs). It is not affiliated with or endorsed by CodeLLDB; please report
> lldbf's problems here, not there.

## Install

```sh
cmake -B build
cmake --build build
cmake --install build      # to ~/.local; choose another place with --prefix
```

This needs Rust, a C++ compiler and CMake. It downloads the LLDB that CodeLLDB is developed against
(about 45 MB, pinned by checksum). See [BUILDING.md](BUILDING.md).

lldbf runs on macOS and Linux. On macOS, LLDB uses Apple's `debugserver`, which comes with Xcode or
its command line tools; if you can compile on the machine, it is there.

## Use

```sh
lldbf ./a.out arg1 arg2              # C / C++ / Objective-C / Swift: build with -g
lldbf target/debug/myapp --flag      # Rust: any cargo debug build
lldbf -b main.rs:42 -b parse ./app   # with breakpoints: file:line or function name
lldbf --pid 12345                    # attach to a running process (detaches on quit)
lldbf -t /dev/ttys004 ./app          # give the program its own terminal (run `tty` there)
lldbf -C /srv -e PORT=8080 ./server  # working directory and environment
lldbf -m /build/app=. ./app           # built elsewhere: where its sources were, and where they are
lldbf --theme carbonfox ./app        # colours: tokyonight (default) or carbonfox
```

`export LLDBF_THEME=carbonfox` in your shell profile makes a theme the default.

The program starts paused with `main` on screen. Place breakpoints, then press `c`.
Everything after the program name is passed to the program. Press `?` for the keys.

Program output appears in the Console tab; press `I` to type a line into the program's input.
A full-screen or very interactive program is better off with its own terminal (`--tty`).

## Keys

| Key | Action |
| --- | --- |
| `c` `F5` | run / continue (restarts an exited program) |
| `n` `F10`, `s` `F11`, `o` `F12` | step over, into, out |
| `p` `Ctrl-C` | pause |
| `u`, `J` | run to the cursor line; move execution to the cursor line |
| `R` | restart |
| `b` `F9`, `B`, `F` | toggle breakpoint on the cursor line; with a condition; on a function |
| `H`, `L` | break on the cursor line only from the Nth hit on; print a message there instead of stopping |
| `W` | on a variable: break when it is written |
| `Enter` `h` `l` | open / close a variable |
| `w`, `=`, `m` | add a watch expression; change a value; show a variable's memory |
| `x`, `D` | hex display; disassembly |
| `1`-`8`, `Tab`, `z` | go to a tab, next pane, zoom the pane |
| `j` `k` `g` `G` `PgUp` `PgDn` | move |
| `e`, `/`, `.` | open a file or go to a line; search; back to the executing line |
| `:` | LLDB command line (Tab completes, Esc leaves, `?expr` evaluates an expression) |
| `I` | send a line to the program's input |
| `q` | quit |

The mouse works too: click a tab, a row, or the gutter (to toggle a breakpoint), and scroll.

## Languages

Breakpoints, stepping and the call stack work for any program with DWARF debug info. Showing
variables and evaluating expressions needs an LLDB that understands the language's types.

| Language | Stepping, breakpoints, stack | Variables, watches, conditions |
| --- | --- | --- |
| C, C++ | yes | yes |
| Objective-C | yes | yes, with summaries for `NSString`, `NSArray` and the like |
| Rust | yes | yes; containers are summarised when `rustc` is on the `PATH` |
| Swift | yes | yes, with Xcode or a Swift toolchain installed (see below) |
| Fortran (gfortran) | yes | no |
| Zig, D, Nim, Odin, ... | expected, not tried | not tried |

### Two adapters

lldbf drives LLDB through a debug adapter, and knows two:

- **codelldb**, the default, built from this repository. Its LLDB covers the C family and Rust.
- **lldb-dap**, which comes with Xcode and with Swift toolchains. Its LLDB is Apple's, the only
  one that understands Swift. lldbf finds it through `xcrun` or the `PATH`, and uses it by itself
  for programs that contain Swift. Without it, Swift code can still be stepped through with
  codelldb, but its variables do not show.

`--adapter codelldb` or `--adapter lldb-dap` picks one by hand; lldb-dap handles C, C++ and
Objective-C as well. Everything in this document works the same under both, with two exceptions
under lldb-dap:

- Running the program again starts a new LLDB session. Breakpoints are carried over, the
  console's too (by function name, or by the line they had resolved to); settings and aliases
  typed into the console are not.
- LLDB cannot write Swift values in place, so `=` on a Swift variable assigns to it instead
  (`expression total = 5`), which works for what can be assigned to.

## Breakpoints

- **Lines** (`b`, `B`, or a click in the gutter). A breakpoint on a line without code moves to
  the next line that has some. Conditions are written in the program's language (`i == 2`,
  `total > 30`).
- **Functions** (`F`). The name is looked up in your program first, so `F add` stops in your
  `add` and not in the system library that happens to have one too. Only when the program has no
  such function is it looked up everywhere (`F malloc`, `F write`). Qualified names work
  (`Shape::area`, `mycrate::parse`).
  In a Rust program `F main` is your `main`, not the C function that calls it.
- **From the Nth hit on** (`H`): `5` passes the first four hits by. For every kind of breakpoint.
  On data, writing the same value again counts as a hit too, though it does not stop the program.
- **Messages** (`L`, source lines only): print something each time instead of stopping. `{...}` is
  replaced with the value of an expression: `total is {total}`. The output is in the Console tab.
- **Editing**: `B`, `H` and `L` also work in the Breakpoints tab, on the selected breakpoint.
- **Instructions**: `b` on a line of the disassembly view (`D`).
- **Data** (`W` on a variable): stop when it is written.
- **Exceptions**: C++ throw and catch, and Rust panics, are switches at the bottom of the
  Breakpoints tab.
- **The console**: anything made with `breakpoint set ...` there appears in the Breakpoints tab
  and in the gutter, and can be switched off or deleted from either side. The tab shows what
  LLDB actually has: hit counts, conditions changed with `breakpoint modify`, one-shot
  breakpoints until they fire.

Running the program again (`R`) keeps the LLDB session, and with it every breakpoint, including
the console's. If you rebuilt the program in the meantime, the new build is what runs: function
breakpoints follow their function, line breakpoints keep their line number.

When lldbf ends, also by a closed terminal or `kill`, it takes the debugged program with it (or
lets go of it, if it was attached).

While the command line is open, letters are text for LLDB, not keys: step with the F-keys, or
press Esc first. (`c`, `n`, `s` and `o` happen to mean the same there.)

The command line is real LLDB: `bt all`, `expr x = 5`, `watchpoint set variable g`,
`image lookup -n foo`, `settings set ...` all work, and the panes refresh afterwards.

## How it is put together

lldbf starts the adapter as a child process and talks the
[Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/) to it, so a crash in
LLDB does not take the interface down.

| Directory | What | From |
| --- | --- | --- |
| `tui/` | the terminal frontend | lldbf |
| `src/codelldb/` | the debug adapter | CodeLLDB, plus `debug_session/frontend.rs` |
| `src/lldb/`, `src/lldb-stub/` | Rust bindings for LLDB's C++ API | CodeLLDB, with a few additions |
| `src/adapter-protocol/`, `src/codelldb-types/` | protocol types | CodeLLDB, plus the `_frontend` request |
| `src/codelldb-launch/` | gives a program a terminal, for other clients of the adapter | CodeLLDB |
| `adapter/scripts/`, `lang_support/` | the adapter's Python parts: scripting API, Rust formatters | CodeLLDB |
| `debuggee/` | sample programs to debug | CodeLLDB |

The frontend needs a few things the protocol has no request for, such as listing every breakpoint
LLDB has, or typing into the program's input. The adapter answers those itself, in Rust, through its
custom `_frontend` request. lldb-dap is not ours to extend, so there the same operations are done by a
small Python script loaded into its LLDB (`tui/scripts/lldb_dap.py`).

`LLDBF_LOG=/tmp/dap.log lldbf ...` records the protocol traffic.

The adapter's own features (expression syntax, formatting, Python API) are described in
[CodeLLDB's manual](https://github.com/vadimcn/codelldb/blob/v1.12.3/MANUAL.md); what it says about
VS Code does not apply here.

## License

[MIT](LICENSE). CodeLLDB is copyright (c) 2016 Vadim Chugunov. An installation also contains LLDB and
Python, under [their own licenses](lldb/licenses/).
