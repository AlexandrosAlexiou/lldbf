use super::*;
use crate::fsutil::lldb_quoted_string;
use serde_json::{json, Value};

impl DebugSession {
    pub(super) fn handle_frontend(&mut self, request: FrontendRequest) -> Result<Value, Error> {
        let find = |id| self.target.find_breakpoint_by_id(id).ok_or("No such breakpoint");
        Ok(match request {
            FrontendRequest::Breakpoints => self.target.breakpoints().map(|bp| describe_breakpoint(&bp)).collect(),
            FrontendRequest::Main => self.find_main().map_or(
                Value::Null,
                |(_, entry)| json!({"file": entry.file_spec().path(), "line": entry.line()}),
            ),
            FrontendRequest::Function { name, cond, hit, on } => {
                let program = self.target.executable();
                let rust_main = if name == "main" { self.break_on_rust_main(program.filename()) } else { None };
                let bp = rust_main.unwrap_or_else(|| {
                    let bp = self.target.breakpoint_create_by_name(&name, Some(program.filename()));
                    if bp.num_locations() > 0 {
                        return bp;
                    }
                    self.target.breakpoint_delete(bp.id());
                    self.target.breakpoint_create_by_name(&name, None)
                });
                bp.set_condition(&cond);
                bp.set_enabled(on);
                let id = bp.id();
                self.set_first_hit(bp, hit);
                json!(id)
            }
            FrontendRequest::Delete { ids } => ids.iter().map(|id| self.target.breakpoint_delete(*id)).collect(),
            FrontendRequest::Enable { ids, on } => {
                for id in ids {
                    find(id)?.set_enabled(on);
                }
                Value::Null
            }
            FrontendRequest::Condition { id, cond, hit } => {
                let bp = find(id)?;
                bp.set_condition(&cond);
                self.set_first_hit(bp, hit);
                Value::Null
            }
            FrontendRequest::Stdin { text } => json!(self.target.process().put_stdin(text.as_bytes())),
        })
    }

    /// The `main` that has source code, and where it starts.
    fn find_main(&self) -> Option<(SBFunction, SBLineEntry)> {
        let contexts = self.target.find_functions("main", FunctionNameType::Auto);
        let mut found = contexts.iter().filter_map(|context| {
            let function = context.function().check()?;
            let entry = function.start_address().line_entry()?;
            Some((function, entry))
        });
        found.find(|(_, entry)| entry.line() > 0)
    }

    /// Breaks on the `main` of a Rust program: `myapp::main`, not the entry shim that is called just `main`.
    fn break_on_rust_main(&self, program: &Path) -> Option<SBBreakpoint> {
        let (function, _) = self.find_main()?;
        let name = Some(function.display_name()).filter(|name| name.ends_with("::main"))?;
        // Where LLDB takes the prologue to end may be in library code inlined into main's first statement.
        // Not skipping the prologue is an option that only the command has.
        let command = format!(
            "breakpoint set --skip-prologue false --shlib {} --name {}",
            lldb_quoted_string(&program.to_string_lossy()),
            lldb_quoted_string(name)
        );
        let before = self.target.num_breakpoints();
        let mut result = SBCommandReturnObject::new();
        self.debugger.command_interpreter().handle_command(&command, &mut result, false);
        (self.target.num_breakpoints() > before).then(|| self.target.breakpoint_at_index(before))
    }
}

fn describe_breakpoint(bp: &SBBreakpoint) -> Value {
    let entry = bp.locations().next().and_then(|location| location.address().line_entry());
    json!({
        "id": bp.id(),
        "on": bp.is_enabled(),
        "once": bp.is_one_shot(),
        "cond": bp.condition().unwrap_or(""),
        "hits": bp.hit_count(),
        "locs": bp.num_locations(),
        "desc": format!("{:?}", bp),
        "file": entry.as_ref().map(|entry| entry.file_spec().path()),
        "line": entry.as_ref().map_or(0, |entry| entry.line()),
    })
}
