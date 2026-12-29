# Prerequisites
- Rust 1.88 or later.
- CMake 3.19 or later.
- A C++ compiler: Xcode's command line tools on macOS; clang, lld and libc++ on Linux.

# Build
```bash
cmake -B build
cmake --build build
build/bin/lldbf path/to/program
```
The build directory has the same layout as an installation, so lldbf can be run from it.

Configuring downloads the LLDB package this version is built against (see `cmake/FetchLLDB.cmake`, which also says how to
upgrade). To use another one:
- `-DLLDB_PACKAGE=<zip file>`: a package from https://github.com/vadimcn/lldb-build/releases
- `-DLLDB_PACKAGE=<LLVM build directory>`, with `-DLLVM_SOURCE_DIR=<LLVM source>` if that is not found by itself.

The toolchain file is chosen for the host; for another target pass `-DCMAKE_TOOLCHAIN_FILE=cmake/toolchain-<triple>.cmake`.

# Working on it
Cargo needs the settings in `build/.cargo/config.toml` (where LLDB is, which adapter to test with), so run it from the
build directory, for example `cd build && cargo test -p lldbf`.

Useful targets:
- `adapter`, `tui`: one half only.
- `debuggee`: CodeLLDB's sample programs, for trying things out.
- `check`: build everything and run all tests.

# Release
Set the version in `tui/Cargo.toml` and `CHANGELOG.md`, then push a tag `v<version>`: CI builds the packages and drafts a
GitHub release with them.

# Test
```bash
cmake --build build --target check
ctest --test-dir build -N              # list the tests
ctest --test-dir build -V -R <regex>   # run some of them
```
- `tui`: the frontend's unit tests, and debug sessions of real C, C++, Rust and Swift programs through the adapter
  (the Swift ones are skipped without swiftc and lldb-dap).
- `cargo_test`: the unit tests of the adapter's crates.
- `dependencies:*`: that the binaries depend on nothing a user may not have.
