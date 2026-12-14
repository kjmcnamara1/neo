//! System clipboard integration (native helpers + OSC 52 terminal escape).

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How `Session` accesses the OS clipboard (`Memory` keeps tests hermetic).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipboardBackend {
    #[default]
    Memory,
    System,
}

const TOOL_TIMEOUT: Duration = Duration::from_millis(200);

/// Encodes `input` as standard RFC 4648 base64 with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 0x3f] as char);
        out.push(TABLE[(n >> 12) & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// Terminal OSC 52 sequence to set the system (`c`) or primary (`p`) clipboard.
pub fn osc52_sequence(primary: bool, text: &str) -> String {
    let target = if primary { 'p' } else { 'c' };
    format!("\x1b]52;{target};{}\x07", encode_base64(text.as_bytes()))
}

fn candidates_write(primary: bool) -> Vec<(&'static str, Vec<&'static str>)> {
    let mut list = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        let args = if primary { vec!["--primary"] } else { vec![] };
        list.push(("wl-copy", args));
    }
    let sel = if primary { "primary" } else { "clipboard" };
    list.push(("xclip", vec!["-selection", sel, "-in"]));
    let xsel_sel = if primary { "--primary" } else { "--clipboard" };
    list.push(("xsel", vec![xsel_sel, "--input"]));
    if !primary {
        list.push(("pbcopy", vec![]));
    }
    list
}

fn candidates_read(primary: bool) -> Vec<(&'static str, Vec<&'static str>)> {
    let mut list = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        let mut args = vec!["--no-newline"];
        if primary {
            args.push("--primary");
        }
        list.push(("wl-paste", args));
    }
    let sel = if primary { "primary" } else { "clipboard" };
    list.push(("xclip", vec!["-selection", sel, "-o"]));
    let xsel_sel = if primary { "--primary" } else { "--clipboard" };
    list.push(("xsel", vec![xsel_sel, "--output"]));
    if !primary {
        list.push(("pbpaste", vec![]));
    }
    list
}

/// Writes `text` via the first available OS clipboard command.
pub fn write_system(primary: bool, text: &str) -> bool {
    for (prog, args) in candidates_write(primary) {
        let Ok(mut child) = Command::new(prog)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let deadline = Instant::now() + TOOL_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if Instant::now() >= deadline => {
                    // Tool forked or stalled; avoid blocking the server loop.
                    return false;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => return false,
            }
        }
    }
    false
}

/// Reads from the first available OS clipboard command (bounded by timeout).
pub fn read_system(primary: bool) -> Option<String> {
    for (prog, args) in candidates_read(primary) {
        let Ok(child) = Command::new(prog)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let out = child.wait_with_output().ok().and_then(|o| {
                o.status
                    .success()
                    .then(|| String::from_utf8(o.stdout).ok())
                    .flatten()
            });
            let _ = tx.send(out);
        });
        if let Ok(res) = rx.recv_timeout(TOOL_TIMEOUT) {
            return res;
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64("é".as_bytes()), "w6k=");
    }

    #[test]
    fn osc52_formats_system_and_primary() {
        assert_eq!(osc52_sequence(false, "hi"), "\x1b]52;c;aGk=\x07");
        assert_eq!(osc52_sequence(true, "hi"), "\x1b]52;p;aGk=\x07");
    }
}
