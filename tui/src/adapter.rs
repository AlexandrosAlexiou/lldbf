//! Finding the debug adapters.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{env, fs};

/// The CodeLLDB version this is a fork of.
pub const VERSION: &str = "v1.12.3";

/// Path of the adapter built from this repository. It sits next to the directory lldbf is in, in the
/// build directory as well as in an installation; `LLDBF_ADAPTER` names another one.
pub fn codelldb() -> Result<PathBuf, String> {
    let path = match env::var_os("LLDBF_ADAPTER") {
        Some(path) => PathBuf::from(path),
        // (Resolved, because lldbf is usually started through a link in some bin directory.)
        None => fs::canonicalize(env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?.with_file_name("../adapter/codelldb"),
    };
    if path.is_file() { Ok(path) } else { Err(format!("the debug adapter is missing: {} (build it with cmake, see BUILDING.md)", path.display())) }
}

/// Path of `lldb-dap`, the adapter of an LLDB that knows Swift: from `LLDBF_LLDB_DAP`, from Xcode, or from the `PATH`.
pub fn lldb_dap() -> Option<PathBuf> {
    if let Some(path) = env::var_os("LLDBF_LLDB_DAP") {
        return Some(PathBuf::from(path)).filter(|p| p.is_file());
    }
    let asked = |program: &str, args: &[&str]| {
        let out = Command::new(program).args(args).stderr(Stdio::null()).output().ok()?;
        Some(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())).filter(|p| out.status.success() && p.is_file())
    };
    asked("xcrun", &["-f", "lldb-dap"]).or_else(|| asked("sh", &["-c", "command -v lldb-dap"]))
}
