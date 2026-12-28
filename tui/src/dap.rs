//! Debug Adapter Protocol transport: the adapter is a child process, messages are
//! `Content-Length` framed JSON on its stdin/stdout.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::app::Msg;

pub struct Dap {
    child: Child,
    stdin: ChildStdin,
    seq: i64,
    log: Option<File>,
}

fn open_log() -> Option<File> {
    let path = std::env::var_os("LLDBF_LOG")?;
    File::options().create(true).append(true).open(path).ok()
}

fn read_msg(r: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut len = 0usize;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse().map_err(|_| io::ErrorKind::InvalidData)?;
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

impl Dap {
    /// Starts the adapter; everything it sends arrives on `tx` tagged with `session`.
    pub fn spawn(adapter: &Path, tx: Sender<Msg>, session: u64) -> io::Result<Dap> {
        let mut child = Command::new(adapter).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut log = open_log();
        thread::spawn(move || {
            while let Ok(Some(msg)) = read_msg(&mut out) {
                if let Some(f) = &mut log {
                    let _ = writeln!(f, "<- {msg}");
                }
                if tx.send(Msg::Dap(session, msg)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Closed(session));
        });
        Ok(Dap { child, stdin, seq: 0, log: open_log() })
    }

    fn write(&mut self, msg: Value) {
        if let Some(f) = &mut self.log {
            let _ = writeln!(f, "-> {msg}");
        }
        let body = msg.to_string();
        // A dead adapter is reported by the reader thread (Msg::Closed), so write errors are not.
        let _ = write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).and_then(|_| self.stdin.flush());
    }

    pub fn request(&mut self, command: &str, arguments: Value) -> i64 {
        self.seq += 1;
        self.write(json!({"seq": self.seq, "type": "request", "command": command, "arguments": arguments}));
        self.seq
    }

    /// Answers a reverse request we do not implement, so the adapter does not wait for us.
    pub fn refuse(&mut self, request: &Value) {
        self.seq += 1;
        self.write(json!({"seq": self.seq, "type": "response", "request_seq": request["seq"], "command": request["command"], "success": false, "message": "not supported"}));
    }

    /// Ends the session and makes sure the adapter is gone. `debuggee` says what to do with a
    /// started program: kill it (`true`) or detach from it (`false`); `None` if none was started.
    pub fn shutdown(mut self, debuggee: Option<bool>) {
        let mut orphans = Vec::new();
        if let Some(terminate) = debuggee {
            self.request("disconnect", json!({"terminateDebuggee": terminate}));
            // The adapter ends its session, and exits, only when its input closes.
            drop(self.stdin);
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(5));
            }
            // An adapter that did not manage that is stuck. Killing it makes LLDB's debug server let the program
            // run on, so the program (the server's child) has to be found now and killed along with it.
            if terminate && matches!(self.child.try_wait(), Ok(None)) {
                orphans = children(&children(&[self.child.id()]));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        for pid in orphans {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

/// Process ids of the children of `parents`.
fn children(parents: &[u32]) -> Vec<u32> {
    let list = parents.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let out = Command::new("pgrep").args(["-P", &list]).output().map(|o| o.stdout).unwrap_or_default();
    String::from_utf8_lossy(&out).split_whitespace().filter_map(|pid| pid.parse().ok()).collect()
}

#[cfg(test)]
#[test]
fn reads_framed_messages() {
    let mut input = io::Cursor::new(b"Content-Length: 7\r\n\r\n{\"a\":1}content-length: 2\r\nX-Other: y\r\n\r\n{}".to_vec());
    assert_eq!(read_msg(&mut input).unwrap(), Some(json!({"a": 1})));
    assert_eq!(read_msg(&mut input).unwrap(), Some(json!({})));
    assert_eq!(read_msg(&mut input).unwrap(), None);
}

/// `cat` as the adapter: what is sent comes straight back, exercising the writer, the framing and the reader thread.
#[cfg(test)]
#[test]
fn talks_to_a_child_process() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut dap = Dap::spawn(Path::new("/bin/cat"), tx, 7).unwrap();
    assert_eq!(dap.request("first", json!({"text": "h\u{e9}llo \u{2192} w\u{f6}rld"})), 1);
    assert_eq!(dap.request("second", json!({})), 2);
    let mut got = Vec::new();
    for _ in 0..2 {
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Msg::Dap(7, m) => got.push(m),
            _ => panic!("unexpected message"),
        }
    }
    assert_eq!(got[0], json!({"seq": 1, "type": "request", "command": "first", "arguments": {"text": "h\u{e9}llo \u{2192} w\u{f6}rld"}}));
    assert_eq!(got[1]["command"], "second");
    // Ending the session ends the process, and the reader reports that.
    let started = Instant::now();
    dap.shutdown(None);
    assert!(matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Msg::Closed(7)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(test)]
#[test]
fn finds_child_processes() {
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    assert!(children(&[std::process::id()]).contains(&child.id()));
    assert!(children(&[child.id()]).is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
}
