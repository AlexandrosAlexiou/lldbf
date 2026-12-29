"""Loaded by lldbf into the LLDB behind lldb-dap: what the debug adapter protocol has no request for.
The counterpart for our own adapter is src/codelldb/src/debug_session/frontend.rs."""
import json

import lldb


def _breakpoints(target, args):
    """Every breakpoint LLDB has, however it was made."""
    found = []
    for b in target.breakpoint_iter():
        text = lldb.SBStream()
        b.GetDescription(text, False)
        entry = b.GetLocationAtIndex(0).GetAddress().GetLineEntry()
        found.append(
            dict(
                id=b.GetID(),
                on=b.IsEnabled(),
                once=b.IsOneShot(),
                cond=b.GetCondition() or "",
                hits=b.GetHitCount(),
                locs=b.GetNumLocations(),
                desc=text.GetData(),
                file=entry.GetFileSpec().fullpath if entry.IsValid() else None,
                line=entry.GetLine(),
            )
        )
    return found


def _main(target, args):
    """File and line where main starts, or None without debug info."""
    for context in target.FindFunctions("main"):
        # The first instruction that belongs to a source line: compiler-generated
        # entry code, such as Swift's for a file's top-level statements, has none.
        for instruction in context.GetFunction().GetInstructions(target):
            entry = instruction.GetAddress().GetLineEntry()
            if entry.IsValid() and entry.GetLine() > 0:
                return dict(file=entry.GetFileSpec().fullpath, line=entry.GetLine())
    return None


def _function(target, args):
    """Breaks on a function: the program's own if it has one of that name, else whichever library's."""
    b = target.BreakpointCreateByName(args["name"], target.GetExecutable().GetFilename())
    if not b.GetNumLocations():
        target.BreakpointDelete(b.GetID())
        b = target.BreakpointCreateByName(args["name"])
    b.SetEnabled(args["on"])
    _condition(target, dict(args, id=b.GetID()))
    return b.GetID()


def _delete(target, args):
    return [target.BreakpointDelete(i) for i in args["ids"]]


def _enable(target, args):
    for i in args["ids"]:
        target.FindBreakpointByID(i).SetEnabled(args["on"])


def _condition(target, args):
    b = target.FindBreakpointByID(args["id"])
    b.SetCondition(args["cond"])
    b.SetIgnoreCount(max(0, args["hit"] - 1 - b.GetHitCount()))


def _stdin(target, args):
    """Types text into the program's standard input."""
    return target.GetProcess().PutSTDIN(args["text"])


def _disassembly(target, args):
    """The instructions of a frame's function: address of the first, listing, and the line the frame is at."""
    frame = target.GetProcess().GetThreadByID(args["thread"]).GetFrameAtIndex(args["frame"])
    function = frame.GetFunction() if frame.GetFunction().IsValid() else frame.GetSymbol()
    listing, line = [], 0
    for instruction in function.GetInstructions(target):
        address = instruction.GetAddress().GetLoadAddress(target)
        if address <= frame.GetPC():
            line = len(listing) + 1
        comment = instruction.GetComment(target)
        text = "0x%x: %-6s %s" % (address, instruction.GetMnemonic(target), instruction.GetOperands(target))
        listing.append(text.rstrip() + ("  ; " + comment if comment else ""))
    return dict(start=function.GetStartAddress().GetLoadAddress(target), text="\n".join(listing), line=line)


OPERATIONS = dict(breakpoints=_breakpoints, main=_main, function=_function, delete=_delete, enable=_enable, condition=_condition, stdin=_stdin, disassembly=_disassembly)


def lldbf_command(debugger, command, result, internal_dict):
    """The LLDB command `lldbf`. Its argument is the hex of a JSON object naming the operation in "op";
    it outputs the result as JSON."""
    args = json.loads(bytes.fromhex(command.strip()).decode())
    result.AppendMessage(json.dumps(OPERATIONS[args["op"]](debugger.GetSelectedTarget(), args)))
