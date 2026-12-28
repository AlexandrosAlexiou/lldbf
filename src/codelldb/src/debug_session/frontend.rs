use super::*;
use serde_json::{json, Value};

impl DebugSession {
    pub(super) fn handle_frontend(&mut self, request: FrontendRequest) -> Result<Value, Error> {
        let find = |id| self.target.find_breakpoint_by_id(id).ok_or("No such breakpoint");
        Ok(match request {
            FrontendRequest::Breakpoints => self.target.breakpoints().map(|bp| describe_breakpoint(&bp)).collect(),
            FrontendRequest::Main => self
                .target
                .find_functions("main", FunctionNameType::Auto)
                .iter()
                .filter_map(|context| context.function().check()?.start_address().line_entry())
                .find(|entry| entry.line() > 0)
                .map_or(Value::Null, |entry| json!({"file": entry.file_spec().path(), "line": entry.line()})),
            FrontendRequest::Function { name, cond, on } => {
                let program = self.target.executable();
                let mut bp = self.target.breakpoint_create_by_name(&name, Some(program.filename()));
                if bp.num_locations() == 0 {
                    self.target.breakpoint_delete(bp.id());
                    bp = self.target.breakpoint_create_by_name(&name, None);
                }
                bp.set_condition(&cond);
                bp.set_enabled(on);
                json!(bp.id())
            }
            FrontendRequest::Delete { ids } => ids.iter().map(|id| self.target.breakpoint_delete(*id)).collect(),
            FrontendRequest::Enable { ids, on } => {
                for id in ids {
                    find(id)?.set_enabled(on);
                }
                Value::Null
            }
            FrontendRequest::Condition { id, cond } => {
                find(id)?.set_condition(&cond);
                Value::Null
            }
            FrontendRequest::Stdin { text } => json!(self.target.process().put_stdin(text.as_bytes())),
        })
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
