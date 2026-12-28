use std::ffi::OsString;
use std::io::{self, BufWriter, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use crossterm::cursor::{Hide, MoveTo, SetCursorStyle, Show};
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event, KeyEvent, KeyEventKind, KeyModifiers,
    KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::queue;
use crossterm::style::{
    Attribute, Color as CtColor, Print, SetAttribute, SetBackgroundColor, SetForegroundColor,
    SetUnderlineColor,
};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

use crate::core::key::{Key, KeyCode, Modifiers};
use crate::core::mouse::{Mouse, MouseKind};
use crate::core::options::OPTION_NAMES;
use crate::core::session::SpaceRequest;
use crate::paths::{log_path, normalize_path, runtime_dir, session_name_from_socket, socket_path};
use crate::protocol::{ClientMsg, ServerMsg, handshake, read_msg, write_msg};
use crate::render::style::{Color, Style};
use crate::render::{CellUpdate, CursorShape};

pub struct ClientArgs {
    pub session: String,
    pub space: SpaceRequest,
    pub files: Vec<PathBuf>,
    /// Raw `--set name=value` flags.
    pub set: Vec<String>,
}

pub struct RemoteClientArgs {
    pub host: String,
    pub session: String,
    pub space: SpaceRequest,
    pub files: Vec<PathBuf>,
    /// Raw `--set name=value` flags.
    pub set: Vec<String>,
}

struct PairStream<R, W> {
    r: R,
    w: W,
}

impl<R: Read, W> Read for PairStream<R, W> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.r.read(buf)
    }
}

impl<R, W: Write> Write for PairStream<R, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.w.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

fn copy_chunks(mut r: impl Read, mut w: impl Write) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                w.write_all(&buf[..n])?;
                w.flush()?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Relays raw bytes between stdin/stdout and the local `neo` session socket.
/// Used as the remote end of an SSH tunnel (`neo --stdio`).
pub fn run_stdio(session: &str) -> anyhow::Result<()> {
    let socket = socket_path(session)?;
    let stream = connect_or_spawn(session, &socket)?;
    let mut write_stream = stream.try_clone()?;
    let read_stream = stream;
    std::thread::spawn(move || {
        let _ = copy_chunks(io::stdin().lock(), &mut write_stream);
        let _ = write_stream.shutdown(Shutdown::Write);
    });
    let _ = copy_chunks(read_stream, io::stdout().lock());
    Ok(())
}

/// Spawns `ssh` running `neo --stdio --session <session>` on `host`.
pub fn spawn_ssh_stdio(
    host: &str,
    session: &str,
    command: Option<&str>,
    interactive: bool,
) -> io::Result<Child> {
    let mut cmd = Command::new("ssh");
    cmd.arg("-T");
    if !interactive {
        cmd.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]);
    }
    let bin = command
        .map(crate::core::remote::shell_quote)
        .unwrap_or_else(|| "neo".into());
    let remote_cmd = format!(
        "{bin} --stdio --session {}",
        crate::core::remote::shell_quote(session)
    );
    cmd.arg("--")
        .arg(host)
        .arg(remote_cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if interactive {
            Stdio::inherit()
        } else {
            Stdio::piped()
        });
    cmd.spawn()
}

/// Connection info injected into neo terminal buffers (`NEO_TERMINAL=1`,
/// `NEO_SOCKET=<path>`, `NEO_SESSION=<name>`, `NEO_TERM_BUF=<id>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEnv {
    pub session: Option<String>,
    pub socket: PathBuf,
    pub term_buf: Option<u64>,
}

/// Reads enclosing neo terminal environment variables, if running inside a
/// neo terminal buffer (`NEO_TERMINAL=1` with an absolute `NEO_SOCKET`).
pub fn terminal_env() -> Option<TerminalEnv> {
    terminal_env_from(std::env::vars_os())
}

fn terminal_env_from(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Option<TerminalEnv> {
    let mut active = false;
    let mut session = None;
    let mut socket = None;
    let mut term_buf = None;
    for (k, v) in vars {
        let Ok(k) = k.into_string() else { continue };
        match k.as_str() {
            "NEO_TERMINAL" => active = v == "1",
            "NEO_SESSION" => {
                if let Ok(s) = v.into_string()
                    && crate::paths::validate_session_name(&s).is_ok()
                {
                    session = Some(s);
                }
            }
            "NEO_SOCKET" => {
                let p = PathBuf::from(v);
                if p.is_absolute() {
                    socket = Some(p);
                }
            }
            "NEO_TERM_BUF" => {
                if let Ok(s) = v.into_string()
                    && let Ok(id) = s.parse::<u64>()
                {
                    term_buf = Some(id);
                }
            }
            _ => {}
        }
    }
    if !active {
        return None;
    }
    Some(TerminalEnv {
        session,
        socket: socket?,
        term_buf,
    })
}

/// Collects `NEO_*` variables whose lowercased suffix is a known option
/// name. Non-UTF-8 entries are skipped; the prefix match is case-sensitive.
fn collect_env(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(String, String)> {
    vars.into_iter()
        .filter_map(|(k, v)| {
            let (k, v) = (k.into_string().ok()?, v.into_string().ok()?);
            let name = k.strip_prefix("NEO_")?.to_lowercase();
            OPTION_NAMES.contains(&name.as_str()).then_some((name, v))
        })
        .collect()
}

/// Splits `--set` flags on the first `=`. Validation of names and values
/// happens in the session.
fn split_set_flags(flags: &[String]) -> Result<Vec<(String, String)>, String> {
    flags
        .iter()
        .map(|f| {
            f.split_once('=')
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .ok_or_else(|| format!("--set expects name=value, got: {f}"))
        })
        .collect()
}

/// Connects to the session socket, spawning a detached server if needed.
pub fn connect_or_spawn(session: &str, socket: &Path) -> anyhow::Result<UnixStream> {
    if let Ok(stream) = UnixStream::connect(socket) {
        return Ok(stream);
    }
    let log = log_path(session)?;
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .with_context(|| format!("cannot open {}", log.display()))?;
    let exe = current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.args(["--server", "--session", session])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    // SAFETY: the closure only calls setsid, which is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            rustix::process::setsid()
                .map(|_| ())
                .map_err(io::Error::from)
        });
    }
    cmd.spawn().context("cannot spawn neo server")?;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            return Ok(stream);
        }
        if Instant::now() >= deadline {
            return Err(anyhow!("neo server failed to start; see {}", log.display()));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Maps a crossterm key event to a neo key. Only press/repeat events count.
pub(crate) fn key_from_crossterm(ev: KeyEvent) -> Option<Key> {
    if !matches!(ev.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return None;
    }
    use crossterm::event::KeyCode as C;
    let shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let code = match ev.code {
        // The kitty protocol reports ctrl-shift-s as 's' plus shift; neo
        // spells shift on a letter as the uppercase letter.
        C::Char(c) if shift => KeyCode::Char(c.to_uppercase().next().unwrap_or(c)),
        // A legacy terminal sends ctrl-\ ] ^ _ as 0x1c..0x1f, which crossterm
        // reads as ctrl-4..7; without this `ctrl-\ ctrl-n` never fires there.
        C::Char(c @ '4'..='7') if ev.modifiers.contains(KeyModifiers::CONTROL) => {
            KeyCode::Char(['\\', ']', '^', '_'][c as usize - '4' as usize])
        }
        C::Char(c) => KeyCode::Char(c),
        C::Enter => KeyCode::Enter,
        C::Esc => KeyCode::Esc,
        C::Backspace => KeyCode::Backspace,
        C::Tab => KeyCode::Tab,
        C::BackTab => KeyCode::BackTab,
        C::Delete => KeyCode::Delete,
        C::Up => KeyCode::Up,
        C::Down => KeyCode::Down,
        C::Left => KeyCode::Left,
        C::Right => KeyCode::Right,
        C::Home => KeyCode::Home,
        C::End => KeyCode::End,
        C::PageUp => KeyCode::PageUp,
        C::PageDown => KeyCode::PageDown,
        C::F(n) => KeyCode::F(n),
        _ => return None,
    };
    let is_char = matches!(code, KeyCode::Char(_));
    Some(Key {
        code,
        mods: Modifiers {
            ctrl: ev.modifiers.contains(KeyModifiers::CONTROL),
            alt: ev.modifiers.contains(KeyModifiers::ALT),
            shift: !is_char
                && code != KeyCode::BackTab
                && ev.modifiers.contains(KeyModifiers::SHIFT),
        },
    })
}

/// The left button, the wheel and middle/right presses; releases are dropped.
fn mouse_from_crossterm(ev: MouseEvent) -> Option<Mouse> {
    let kind = match ev.kind {
        MouseEventKind::Down(MouseButton::Left) => MouseKind::Down,
        MouseEventKind::Drag(MouseButton::Left) => MouseKind::Drag,
        // Shift + wheel scrolls sideways, like most GUI editors.
        MouseEventKind::ScrollUp if ev.modifiers.contains(KeyModifiers::SHIFT) => {
            MouseKind::ScrollLeft
        }
        MouseEventKind::ScrollDown if ev.modifiers.contains(KeyModifiers::SHIFT) => {
            MouseKind::ScrollRight
        }
        MouseEventKind::ScrollUp => MouseKind::ScrollUp,
        MouseEventKind::ScrollDown => MouseKind::ScrollDown,
        MouseEventKind::ScrollLeft => MouseKind::ScrollLeft,
        MouseEventKind::ScrollRight => MouseKind::ScrollRight,
        MouseEventKind::Down(MouseButton::Middle) => MouseKind::Middle,
        MouseEventKind::Down(MouseButton::Right) => MouseKind::Right,
        _ => return None,
    };
    Some(Mouse {
        kind,
        x: ev.column,
        y: ev.row,
    })
}

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
/// The terminal answered the Kitty graphics query (set once at startup).
static GRAPHICS: AtomicBool = AtomicBool::new(false);
/// The window's `mouse` option, from `ServerMsg::MouseCapture`; entering
/// the terminal (startup, resume after suspend) captures only when set.
static MOUSE_CAPTURE: AtomicBool = AtomicBool::new(true);

/// Restores the terminal. Idempotent: only the first call after entering acts.
fn restore_terminal() {
    if TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = io::stdout();
        if GRAPHICS.load(Ordering::SeqCst) {
            // Images outlive the alternate screen; take them down.
            let _ = queue!(out, Print(crate::graphics::DELETE_ALL_SEQUENCE));
        }
        let _ = queue!(
            out,
            DisableMouseCapture,
            PopKeyboardEnhancementFlags,
            LeaveAlternateScreen,
            SetCursorStyle::DefaultUserShape,
            Show,
            Print(RESET_CURSOR_COLOR)
        );
        let _ = out.flush();
        let _ = disable_raw_mode();
    }
}

fn set_mouse_capture(out: &mut impl Write, on: bool) -> io::Result<()> {
    if on {
        queue!(out, EnableMouseCapture)
    } else {
        queue!(out, DisableMouseCapture)
    }
}

struct TerminalGuard;

/// Raw mode, the alternate screen and the kitty keyboard protocol's
/// "disambiguate" level (pushed on the alternate screen's own stack, popped
/// before leaving it). With it, keys a legacy encoding loses arrive whole:
/// `alt-enter` through multiplexers that drop the alt of a legacy enter
/// (tuios), `ctrl-i` apart from `tab`, `esc` apart from alt. Terminals
/// without the protocol ignore it.
fn enter_terminal() -> io::Result<()> {
    enable_raw_mode()?;
    TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
    let mut out = io::stdout();
    // Alternate keys: ctrl-shift-/ arrives as ctrl-? (the shifted key).
    let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS;
    if let Err(e) = queue!(
        out,
        EnterAlternateScreen,
        PushKeyboardEnhancementFlags(flags)
    )
    .and_then(|()| set_mouse_capture(&mut out, MOUSE_CAPTURE.load(Ordering::SeqCst)))
    .and_then(|()| out.flush())
    {
        restore_terminal();
        return Err(e);
    }
    Ok(())
}

impl TerminalGuard {
    fn enter() -> io::Result<TerminalGuard> {
        enter_terminal()?;
        Ok(TerminalGuard)
    }
}

/// `ctrl-z`: give the terminal back and stop until the shell resumes us
/// (`fg`), then take it again. The window stays in the server meanwhile.
fn suspend() {
    restore_terminal();
    let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TSTP);
    // Execution continues here after SIGCONT.
    let _ = enter_terminal();
}

/// Whether `k` is the suspend key, which the client keeps for itself.
fn is_suspend(k: &Key) -> bool {
    k.code == KeyCode::Char('z') && k.mods.ctrl && !k.mods.alt
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn to_ct_color(c: Color) -> CtColor {
    match c {
        Color::Reset => CtColor::Reset,
        Color::Indexed(n) => CtColor::AnsiValue(n),
        Color::Rgb(r, g, b) => CtColor::Rgb { r, g, b },
    }
}

fn queue_style(out: &mut impl Write, style: Style) -> io::Result<()> {
    queue!(
        out,
        SetAttribute(Attribute::Reset),
        SetForegroundColor(to_ct_color(style.fg)),
        SetBackgroundColor(to_ct_color(style.bg))
    )?;
    if style.reverse {
        queue!(out, SetAttribute(Attribute::Reverse))?;
    }
    if style.bold {
        queue!(out, SetAttribute(Attribute::Bold))?;
    }
    if style.italic {
        queue!(out, SetAttribute(Attribute::Italic))?;
    }
    if style.underline {
        queue!(out, SetAttribute(Attribute::Underlined))?;
    }
    if style.strikethrough {
        queue!(out, SetAttribute(Attribute::CrossedOut))?;
    }
    if style.undercurl {
        queue!(out, SetAttribute(Attribute::Undercurled))?;
    }
    if style.sp != Color::Reset && (style.underline || style.undercurl) {
        queue!(out, SetUnderlineColor(to_ct_color(style.sp)))?;
    }
    Ok(())
}

/// OSC 112: back to the terminal's own cursor colour.
const RESET_CURSOR_COLOR: &str = "\x1b]112\x1b\\";

/// The terminal's 16 ANSI colours, for theme colours given by index.
type Palette = [Option<(u8, u8, u8)>; 16];

/// Asks the terminal for its palette (OSC 4) and whether it speaks
/// Kitty graphics. The wait ends on the DA1 reply — but some terminals
/// (Ghostty, Kitty) answer DA1 before the graphics `OK`, so after DA1
/// we keep reading a grace window for the graphics reply; if it never
/// comes, a strong env hint (not inside tmux/screen, which may eat
/// the APC) still counts as support.
fn query_terminal() -> (Palette, bool, bool, bool) {
    use std::io::IsTerminal;
    use std::os::fd::AsFd;
    let mut out = io::stdout();
    let mut q = String::from("\x1b[?69$p");
    // Before the graphics query: replies come in order, and its reply ends the wait.
    q.push_str(MULTI_CURSOR_QUERY);
    q.push_str(crate::graphics::QUERY_SEQUENCE);
    q.push_str(
        &(0..16)
            .map(|i| format!("\x1b]4;{i};?\x1b\\"))
            .collect::<String>(),
    );
    q.push_str("\x1b[c");
    if !io::stdin().is_terminal()
        || out
            .write_all(q.as_bytes())
            .and_then(|()| out.flush())
            .is_err()
    {
        return ([None; 16], false, false, false);
    }
    let stdin = io::stdin();
    let fd = stdin.as_fd();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
    let mut buf = Vec::new();
    let mut da1_at: Option<std::time::Instant> = None;
    loop {
        if parse_kitty(&buf) {
            break;
        }
        if has_da1(&buf) {
            let at = *da1_at.get_or_insert_with(std::time::Instant::now);
            if at.elapsed() > std::time::Duration::from_millis(300) {
                break;
            }
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let Ok(timeout) = rustix::event::Timespec::try_from(left) else {
            break;
        };
        let mut fds = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        if left.is_zero() || !matches!(rustix::event::poll(&mut fds, Some(&timeout)), Ok(1..)) {
            break;
        }
        let mut chunk = [0u8; 1024];
        match rustix::io::read(fd, &mut chunk) {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    let graphics = parse_kitty(&buf) || (da1_at.is_some() && env_graphics_hint());
    (
        parse_palette(&buf),
        graphics,
        parse_scroll_margins(&buf),
        parse_multi_cursors(&buf),
    )
}

/// Kitty's multiple cursors protocol: ask which features the terminal supports.
const MULTI_CURSOR_QUERY: &str = "\x1b[> q";

/// Whether `buf` holds a multiple-cursors reply listing shape 29 (follow
/// the main cursor's shape), the one neo uses.
fn parse_multi_cursors(buf: &[u8]) -> bool {
    let text = String::from_utf8_lossy(buf);
    text.split("\x1b[>").skip(1).any(|reply| {
        reply
            .split_once(" q")
            .is_some_and(|(params, _)| params.split(';').any(|p| p == "29"))
    })
}

/// Formats a Kitty multiple-cursors colour sequence (`which` is `30` for
/// text under extra cursors or `40` for the extra cursor itself).
fn extra_cursor_color_seq(which: u8, c: Color) -> String {
    match c {
        Color::Reset => format!("\x1b[>{which};0 q"),
        Color::Rgb(r, g, b) => format!("\x1b[>{which};2:{r}:{g}:{b} q"),
        Color::Indexed(n) => format!("\x1b[>{which};5:{n} q"),
    }
}

/// Replaces the terminal's extra cursors with `cursors` (x, y), shaped
/// like the main cursor and coloured with `CursorSecondary` (`fg`, `bg`).
fn extra_cursors_sequence(cursors: &[(u16, u16)], fg: Color, bg: Color) -> String {
    let mut seq = String::from("\x1b[>0;4 q");
    if !cursors.is_empty() {
        seq.push_str(&extra_cursor_color_seq(30, fg));
        seq.push_str(&extra_cursor_color_seq(40, bg));
        seq.push_str("\x1b[>29;2");
        for (x, y) in cursors {
            seq.push_str(&format!(":{}:{}", y + 1, x + 1));
        }
        seq.push_str(" q");
    }
    seq
}

fn in_multiplexer() -> bool {
    let non_empty = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    non_empty("TMUX") || non_empty("STY")
}

/// Whether `buf` holds a DECRQM `?69` reply supporting DECLRMM (`;1$y` or `;2$y`).
fn parse_scroll_margins(buf: &[u8]) -> bool {
    let text = String::from_utf8_lossy(buf);
    text.contains("\x1b[?69;1$y") || text.contains("\x1b[?69;2$y")
}

/// Whether the environment says this is a Kitty-graphics terminal
/// (Ghostty/Kitty/WezTerm/Contour) not behind a multiplexer that may
/// swallow the APC. Only a fallback for when the query went unanswered.
fn env_graphics_hint() -> bool {
    let non_empty = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if non_empty("TMUX") || non_empty("STY") {
        return false;
    }
    if non_empty("KITTY_WINDOW_ID") || non_empty("WEZTERM_PANE") {
        return true;
    }
    if let Ok(p) = std::env::var("TERM_PROGRAM")
        && matches!(p.as_str(), "ghostty" | "WezTerm" | "kitty" | "contour")
    {
        return true;
    }
    matches!(std::env::var("TERM"), Ok(t) if t == "xterm-kitty" || t.contains("ghostty"))
}

/// Whether `buf` holds a Kitty graphics OK reply (`ESC _ G i=31;OK`).
fn parse_kitty(buf: &[u8]) -> bool {
    let text = String::from_utf8_lossy(buf);
    text.split("\x1b_G").skip(1).any(|reply| {
        let head = reply.split("\x1b\\").next().unwrap_or_default();
        head.contains(";OK")
    })
}

/// Whether `buf` holds a DA1 reply (`ESC [ ? … c`).
fn has_da1(buf: &[u8]) -> bool {
    buf.windows(3)
        .position(|w| w == b"\x1b[?")
        .is_some_and(|i| buf[i + 3..].contains(&b'c'))
}

/// The colours in OSC 4 replies: `ESC ] 4 ; N ; rgb:R/G/B` (1-4 hex digits
/// per channel), ended by BEL or ST.
fn parse_palette(buf: &[u8]) -> Palette {
    let mut pal = [None; 16];
    let text = String::from_utf8_lossy(buf);
    for reply in text.split("\x1b]4;").skip(1) {
        let reply = reply.split(['\x07', '\x1b']).next().unwrap_or_default();
        let Some((n, spec)) = reply.split_once(';') else {
            continue;
        };
        let (Ok(n), Some(spec)) = (n.parse::<usize>(), spec.strip_prefix("rgb:")) else {
            continue;
        };
        let chan = |h: &str| {
            let v = u32::from_str_radix(h, 16).ok()?;
            let max = (1u32 << (4 * h.len().clamp(1, 4))) - 1;
            u8::try_from(v * 255 / max).ok()
        };
        let mut parts = spec.split('/').map(chan);
        if let (Some(slot), Some(Some(r)), Some(Some(g)), Some(Some(b))) =
            (pal.get_mut(n), parts.next(), parts.next(), parts.next())
        {
            *slot = Some((r, g, b));
        }
    }
    pal
}

/// `c` as RGB: palette colours from the terminal, the 256-colour cube and
/// gray ramp computed; `None` for `Reset` or an unknown palette entry.
fn color_rgb(c: Color, pal: &Palette) -> Option<(u8, u8, u8)> {
    let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
    match c {
        Color::Reset => None,
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(n @ 0..16) => pal[n as usize],
        Color::Indexed(n @ 16..232) => {
            let n = n - 16;
            Some((level(n / 36), level(n / 6 % 6), level(n % 6)))
        }
        Color::Indexed(n) => {
            let v = 8 + 10 * (n - 232);
            Some((v, v, v))
        }
    }
}

/// The server's image boxes shrunk to each image's aspect ratio, using
/// the terminal's cell pixel size when it reports one (an ioctl, only
/// asked while images show).
fn fit_images(images: &[crate::graphics::ImagePlacement]) -> Vec<crate::graphics::ImagePlacement> {
    if images.is_empty() {
        return Vec::new();
    }
    let cell = crossterm::terminal::window_size().ok().and_then(|s| {
        (s.width > 0 && s.height > 0 && s.columns > 0 && s.rows > 0).then(|| {
            (
                u32::from(s.width) / u32::from(s.columns),
                u32::from(s.height) / u32::from(s.rows),
            )
        })
    });
    images
        .iter()
        .map(|p| crate::graphics::fit(p, cell))
        .collect()
}

/// Paints a draw message with the cursor's shape, colour (OSC 12; `None`
/// resets it) and blink. Images upload `uploads` first, then the
/// placement diff against `placed` (the previous frame's): deletions
/// for gone/changed placements, placements for new/changed ones;
/// a `clear` frame deletes everything first. Does not flush; the
/// caller flushes once per frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    out: &mut impl Write,
    cells: &[CellUpdate],
    scrolls: &[crate::render::ScrollOp],
    term_width: u16,
    clear: bool,
    cursor: Option<(u16, u16)>,
    (shape, color, blink): (CursorShape, Option<(u8, u8, u8)>, bool),
    uploads: &[crate::graphics::ImageUpload],
    images: &[crate::graphics::ImagePlacement],
    placed: &mut Vec<crate::graphics::ImagePlacement>,
    graphics: bool,
) -> io::Result<()> {
    if clear {
        queue!(out, Clear(ClearType::All))?;
    }
    if !scrolls.is_empty() {
        // Reset SGR/BCE before scrolling so newly exposed lines don't smear an old background.
        queue!(out, SetAttribute(Attribute::Reset))?;
        for op in scrolls {
            if op.by == 0 || op.rect.width == 0 || op.rect.height == 0 {
                continue;
            }
            let n = op.by.unsigned_abs();
            let top = op.rect.y + 1;
            let bot = op.rect.y + op.rect.height;
            let scroll_cmd = if op.by > 0 { 'S' } else { 'T' };
            if op.rect.x == 0 && op.rect.width >= term_width {
                queue!(
                    out,
                    Print(format!("\x1b[{top};{bot}r\x1b[{n}{scroll_cmd}\x1b[r"))
                )?;
            } else {
                let left = op.rect.x + 1;
                let right = op.rect.x + op.rect.width;
                // Always reset DECSLRM (`\x1b[s`) while `?69h` is still active; once
                // `?69l` is sent, `\x1b[s` means SCOSC (save cursor) instead.
                queue!(
                    out,
                    Print(format!(
                        "\x1b[?69h\x1b[{left};{right}s\x1b[{top};{bot}r\x1b[{n}{scroll_cmd}\x1b[r\x1b[s\x1b[?69l"
                    ))
                )?;
            }
        }
    }
    let mut current: Option<Style> = None;
    // Column just after the last printed cell, with its row.
    let mut next: Option<(u16, u16)> = None;
    for (i, c) in cells.iter().enumerate() {
        if c.cell.symbol.is_empty() {
            continue;
        }
        if next != Some((c.x, c.y)) {
            queue!(out, MoveTo(c.x, c.y))?;
        }
        if current != Some(c.cell.style) {
            queue_style(out, c.cell.style)?;
            current = Some(c.cell.style);
        }
        queue!(out, Print(&c.cell.symbol))?;
        let wide = cells
            .get(i + 1)
            .is_some_and(|n| n.cell.symbol.is_empty() && n.y == c.y && n.x == c.x + 1);
        next = Some((c.x + if wide { 2 } else { 1 }, c.y));
    }
    if graphics {
        if clear && !placed.is_empty() {
            queue!(out, Print(crate::graphics::DELETE_ALL_SEQUENCE))?;
            placed.clear();
        }
        if !scrolls.is_empty() {
            placed.retain(|old| {
                let r = crate::core::layout::Rect {
                    x: old.x,
                    y: old.y,
                    width: old.cols,
                    height: old.rows,
                };
                !scrolls.iter().any(|op| op.rect.intersects(r))
            });
        }
        for up in uploads {
            // Delete by image first: clears any stale placements of it
            // (placement-scoped delete is unreliable in some terminals).
            queue!(
                out,
                Print(crate::graphics::delete_image_sequence(up.id)),
                Print(crate::graphics::transmit_sequence(up))
            )?;
        }
        for old in placed.iter() {
            if !images.iter().any(|p| p.id == old.id) {
                queue!(out, Print(crate::graphics::delete_image_sequence(old.id)))?;
            }
        }
        for p in images {
            if !placed.contains(p) {
                queue!(
                    out,
                    MoveTo(p.x, p.y),
                    Print(crate::graphics::place_sequence(p))
                )?;
            }
        }
        *placed = images.to_vec();
    }
    queue!(out, SetAttribute(Attribute::Reset))?;
    queue!(
        out,
        match (shape, blink) {
            (CursorShape::Block, false) => SetCursorStyle::SteadyBlock,
            (CursorShape::Bar, false) => SetCursorStyle::SteadyBar,
            (CursorShape::Underline, false) => SetCursorStyle::SteadyUnderScore,
            (CursorShape::Block, true) => SetCursorStyle::BlinkingBlock,
            (CursorShape::Bar, true) => SetCursorStyle::BlinkingBar,
            (CursorShape::Underline, true) => SetCursorStyle::BlinkingUnderScore,
        }
    )?;
    match color {
        Some((r, g, b)) => queue!(out, Print(format!("\x1b]12;#{r:02x}{g:02x}{b:02x}\x1b\\")))?,
        None => queue!(out, Print(RESET_CURSOR_COLOR))?,
    }
    match cursor {
        Some((x, y)) => queue!(out, MoveTo(x, y), Show),
        None => queue!(out, Hide),
    }
}

fn mismatch_hint(session: &str) -> String {
    format!(
        "the running neo server for session '{session}' was built from a different version; stop it with: pkill -f 'neo --server --session {session}'"
    )
}

/// Asks the running server for `session` to shut down. Never spawns one.
pub fn kill_server(session: &str, force: bool) -> anyhow::Result<()> {
    kill_server_at(&socket_path(session)?, session, force)
}

/// Names of sessions with a live server, sorted. Stale socket files (a
/// server that died without cleaning up) are skipped by probing each
/// socket. Never spawns a server.
pub fn list_sessions() -> anyhow::Result<Vec<String>> {
    list_sessions_in(&runtime_dir()?)
}

pub fn list_sessions_in(dir: &Path) -> anyhow::Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => {
            return Err(e).context(format!("cannot read {}", dir.display()));
        }
    };
    let mut names = vec![];
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = session_name_from_socket(&path)
            && UnixStream::connect(&path).is_ok()
        {
            names.push(name.to_string());
        }
    }
    names.sort();
    Ok(names)
}

pub fn kill_server_at(socket: &Path, session: &str, force: bool) -> anyhow::Result<()> {
    let mut stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            anyhow!("no neo server running for session {session}")
        }
        _ => anyhow::Error::new(e).context(format!("cannot connect to {}", socket.display())),
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    handshake(&mut stream).map_err(|e| {
        if e.kind() == io::ErrorKind::InvalidData {
            anyhow::Error::new(e).context(mismatch_hint(session))
        } else {
            e.into()
        }
    })?;
    write_msg(&mut stream, &ClientMsg::Shutdown { force })?;
    match read_msg::<ServerMsg>(&mut stream)? {
        Some(ServerMsg::Exit { error: None }) => Ok(()),
        Some(ServerMsg::Exit { error: Some(e) }) => Err(anyhow!(e)),
        Some(_) | None => Err(anyhow!("server closed the connection without replying")),
    }
}

/// Asks an existing session server to open files or switch spaces (used when
/// `neo` is invoked from inside a neo terminal buffer). Returns `Ok(false)`
/// when the socket is missing or refused (stale env leaked from a closed
/// session), so callers can launch neo normally instead. Never spawns a
/// server or enters raw mode.
pub fn try_open_in_session(
    socket: &Path,
    session: &str,
    space: SpaceRequest,
    files: &[PathBuf],
    term_buf: Option<u64>,
    has_set: bool,
) -> anyhow::Result<bool> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(false);
        }
        Err(e) => {
            return Err(
                anyhow::Error::new(e).context(format!("cannot connect to {}", socket.display()))
            );
        }
    };
    if has_set {
        return Err(anyhow!(
            "--set is not supported when opening in the current neo session"
        ));
    }
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    handshake(&mut stream).map_err(|e| {
        if e.kind() == io::ErrorKind::InvalidData {
            anyhow::Error::new(e).context(mismatch_hint(session))
        } else {
            e.into()
        }
    })?;
    let cwd = std::env::current_dir().context("cannot read current directory")?;
    let files = files.iter().map(|f| normalize_path(&cwd, f)).collect();
    write_msg(
        &mut stream,
        &ClientMsg::Open {
            cwd,
            space,
            files,
            term_buf,
        },
    )?;
    match read_msg::<ServerMsg>(&mut stream)? {
        Some(ServerMsg::Exit { error: None }) => Ok(true),
        Some(ServerMsg::Exit { error: Some(e) }) => Err(anyhow!(e)),
        Some(_) | None => Err(anyhow!("server closed the connection without replying")),
    }
}

pub fn run(args: ClientArgs) -> anyhow::Result<()> {
    let cli = split_set_flags(&args.set).map_err(|e| anyhow!(e))?;
    let env = collect_env(std::env::vars_os());
    let socket = socket_path(&args.session)?;
    let mut stream = connect_or_spawn(&args.session, &socket)?;
    handshake(&mut stream).map_err(|e| {
        if e.kind() == io::ErrorKind::InvalidData {
            anyhow::Error::new(e).context(mismatch_hint(&args.session))
        } else {
            e.into()
        }
    })?;

    let cwd = std::env::current_dir().context("cannot read current directory")?;
    let files = args.files.iter().map(|f| normalize_path(&cwd, f)).collect();
    let (width, height) = crossterm::terminal::size().context("cannot read terminal size")?;

    // Query before Hello: the server needs the graphics answer, and the
    // query reads stdin directly, so no event thread may run yet.
    let _guard = TerminalGuard::enter()?;
    let (palette, graphics, scroll_margins, multi_cursors) = query_terminal();
    GRAPHICS.store(graphics, Ordering::SeqCst);
    let nested_mux = in_multiplexer();
    let mut writer = stream.try_clone()?;
    let shutdown_handle = stream.try_clone()?;
    let hello = ClientMsg::Hello {
        cwd,
        space: args.space,
        files,
        width,
        height,
        env,
        cli,
        graphics,
        scroll_margins,
        nested_mux,
        multi_cursors,
    };
    write_msg(&mut writer, &hello)?;
    let restart = run_loop(
        width,
        height,
        palette,
        graphics,
        multi_cursors,
        stream,
        writer,
        move || {
            let _ = shutdown_handle.shutdown(Shutdown::Both);
        },
    )?;
    match restart {
        Some(space) => Err(reexec(&args.session, &space, &args.set)),
        None => Ok(()),
    }
}

/// Replaces this client with a fresh `neo --session S --space SPACE`, which
/// spawns the new server (from the binary on disk now, so a rebuilt neo
/// takes over) and reattaches to the space's restored window. Returns only
/// on failure.
fn reexec(session: &str, space: &str, set: &[String]) -> anyhow::Error {
    use std::os::unix::process::CommandExt;
    let exe = match current_exe() {
        Ok(exe) => exe,
        Err(e) => return e,
    };
    let mut cmd = Command::new(exe);
    cmd.args(["--session", session, "--space", space]);
    for s in set {
        cmd.args(["--set", s]);
    }
    anyhow::Error::new(cmd.exec()).context("cannot restart neo")
}

/// This executable's path. After a rebuild replaced the binary, Linux
/// reports the old inode as `<path> (deleted)`: the new file at `<path>` is
/// the one to run.
fn current_exe() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("cannot locate neo executable")?;
    if !exe.exists()
        && let Some(live) = exe
            .to_str()
            .and_then(|s| s.strip_suffix(" (deleted)"))
            .map(PathBuf::from)
            .filter(|p| p.exists())
    {
        return Ok(live);
    }
    Ok(exe)
}

/// Connects directly to a remote `neo` server over interactive SSH (`neo --remote`).
pub fn run_remote(args: RemoteClientArgs) -> anyhow::Result<()> {
    if args.host.is_empty()
        || args
            .host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || args.host.starts_with('-')
    {
        return Err(anyhow!("invalid remote host: {:?}", args.host));
    }
    let cli = split_set_flags(&args.set).map_err(|e| anyhow!(e))?;
    let env = collect_env(std::env::vars_os());
    let mut child = spawn_ssh_stdio(&args.host, &args.session, None, true)
        .with_context(|| format!("cannot spawn ssh for {}", args.host))?;
    let stdin = child.stdin.take().context("ssh stdin unavailable")?;
    let stdout = child.stdout.take().context("ssh stdout unavailable")?;
    let mut pair = PairStream {
        r: stdout,
        w: stdin,
    };
    if let Err(e) = handshake(&mut pair) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(anyhow!(e));
    }
    let (width, height) = crossterm::terminal::size().context("cannot read terminal size")?;
    let _guard = TerminalGuard::enter()?;
    let (palette, graphics, scroll_margins, multi_cursors) = query_terminal();
    GRAPHICS.store(graphics, Ordering::SeqCst);
    let nested_mux = in_multiplexer();
    write_msg(
        &mut pair.w,
        &ClientMsg::Hello {
            cwd: PathBuf::new(),
            space: args.space,
            files: args.files,
            width,
            height,
            env,
            cli,
            graphics,
            scroll_margins,
            nested_mux,
            multi_cursors,
        },
    )?;
    let child_slot = Arc::new(Mutex::new(Some(child)));
    let child_for_exit = Arc::clone(&child_slot);
    let res = run_loop(
        width,
        height,
        palette,
        graphics,
        multi_cursors,
        pair.r,
        pair.w,
        move || {
            if let Ok(mut g) = child_for_exit.lock()
                && let Some(mut c) = g.take()
            {
                let _ = c.kill();
                let _ = c.wait();
            }
        },
    );
    if let Ok(mut g) = child_slot.lock()
        && let Some(mut c) = g.take()
    {
        let _ = c.wait();
    }
    // A restarted remote server is not followed: run `neo --remote` again.
    res.map(|_| ())
}

#[allow(clippy::too_many_arguments)]
fn run_loop<R, W>(
    width: u16,
    height: u16,
    palette: Palette,
    graphics: bool,
    multi_cursors: bool,
    mut reader: R,
    mut writer: W,
    on_input_exit: impl FnOnce() + Send + 'static,
) -> anyhow::Result<Option<String>>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let _ = height;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    // Exits with the process; no join needed.
    std::thread::spawn(move || {
        while let Ok(ev) = crossterm::event::read() {
            let msg = match ev {
                Event::Key(k) => match key_from_crossterm(k) {
                    Some(key) if is_suspend(&key) => {
                        suspend();
                        // A resize makes the server redraw everything; the
                        // alternate screen was left, so images are gone.
                        let Ok((width, height)) = crossterm::terminal::size() else {
                            continue;
                        };
                        ClientMsg::Resize {
                            width,
                            height,
                            images_lost: true,
                        }
                    }
                    Some(key) => ClientMsg::Key(key),
                    None => continue,
                },
                Event::Resize(width, height) => ClientMsg::Resize {
                    width,
                    height,
                    images_lost: false,
                },
                Event::Mouse(m) => match mouse_from_crossterm(m) {
                    Some(m) => ClientMsg::Mouse(m),
                    None => continue,
                },
                _ => continue,
            };
            if write_msg(&mut writer, &msg).is_err() {
                break;
            }
        }
        drop(writer);
        // Wake the main loop's blocking read so it sees EOF and exits.
        on_input_exit();
    });

    let mut placed: Vec<crate::graphics::ImagePlacement> = Vec::new();
    let mut grid_width = width;
    let mut shown_extra: Vec<(u16, u16)> = Vec::new();
    let mut shown_extra_colors = (Color::Reset, Color::Reset);
    // Set by `ServerMsg::Restart`: the space to reattach to once the server is gone.
    let mut restart: Option<String> = None;
    loop {
        match read_msg::<ServerMsg>(&mut reader) {
            Ok(Some(ServerMsg::Draw {
                clear,
                cells,
                cursor,
                cursor_shape,
                cursor_color,
                cursor_blink,
                images,
                uploads,
                scrolls,
                extra_cursors,
                extra_cursor_fg,
                extra_cursor_bg,
            })) => {
                if clear {
                    grid_width = cells.iter().map(|c| c.x + 1).max().unwrap_or(grid_width);
                }
                // Lock only for this frame; never hold it across a blocking read.
                let images = fit_images(&images);
                let mut out = BufWriter::new(io::stdout().lock());
                let look = (
                    cursor_shape,
                    color_rgb(cursor_color, &palette),
                    cursor_blink,
                );
                paint(
                    &mut out,
                    &cells,
                    &scrolls,
                    grid_width,
                    clear,
                    cursor,
                    look,
                    &uploads,
                    &images,
                    &mut placed,
                    graphics,
                )?;
                // A clear (ED 2) also removed the terminal's extra cursors.
                let extra_colors = (extra_cursor_fg, extra_cursor_bg);
                if multi_cursors
                    && (clear
                        || extra_cursors != shown_extra
                        || (!extra_cursors.is_empty() && extra_colors != shown_extra_colors))
                {
                    out.write_all(
                        extra_cursors_sequence(&extra_cursors, extra_cursor_fg, extra_cursor_bg)
                            .as_bytes(),
                    )?;
                    if !extra_cursors.is_empty() {
                        shown_extra_colors = extra_colors;
                    }
                    shown_extra = extra_cursors;
                }
                out.flush()?;
            }
            Ok(Some(ServerMsg::ClipboardSet { primary, text })) => {
                let seq = crate::clipboard::osc52_sequence(primary, &text);
                let mut out = io::stdout().lock();
                let _ = out.write_all(seq.as_bytes()).and_then(|()| out.flush());
            }
            Ok(Some(ServerMsg::MouseCapture(on))) => {
                MOUSE_CAPTURE.store(on, Ordering::SeqCst);
                if TERMINAL_ACTIVE.load(Ordering::SeqCst) {
                    let mut out = io::stdout().lock();
                    set_mouse_capture(&mut out, on)?;
                    out.flush()?;
                }
            }
            Ok(Some(ServerMsg::Spaces { .. } | ServerMsg::SwitchPeer(_))) => {}
            Ok(Some(ServerMsg::DetachClient)) => {
                restore_terminal();
                return Ok(None);
            }
            Ok(Some(ServerMsg::Restart { space })) => restart = Some(space),
            Ok(Some(ServerMsg::Exit { error })) => {
                restore_terminal();
                return match error {
                    Some(e) => Err(anyhow!(e)),
                    None => Ok(restart),
                };
            }
            Ok(None) | Err(_) if restart.is_some() => {
                restore_terminal();
                return Ok(restart);
            }
            Ok(None) | Err(_) => {
                restore_terminal();
                return Err(anyhow!("lost connection to neo server"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn palette_replies_and_colours() {
        let buf = b"\x1b]4;5;rgb:b4b4/8e8e/adad\x1b\\\x1b]4;1;rgb:f/0/80\x07\x1b[?62;22c";
        assert!(has_da1(buf));
        assert!(!has_da1(b"\x1b]4;5;rgb:b4b4/8e8e/adad\x07"));
        let pal = parse_palette(buf);
        assert_eq!(pal[5], Some((0xb4, 0x8e, 0xad)));
        assert_eq!(pal[1], Some((255, 0, 0x80)));
        assert_eq!(pal[2], None);
        assert_eq!(color_rgb(Color::Indexed(5), &pal), Some((0xb4, 0x8e, 0xad)));
        assert_eq!(color_rgb(Color::Indexed(2), &pal), None);
        assert_eq!(color_rgb(Color::Indexed(196), &pal), Some((255, 0, 0)));
        assert_eq!(color_rgb(Color::Indexed(244), &pal), Some((128, 128, 128)));
        assert_eq!(color_rgb(Color::Reset, &pal), None);
        let mut out = Vec::new();
        let look = (CursorShape::Underline, Some((1, 2, 255)), true);
        paint_plain(&mut out, &[], false, Some((0, 0)), look);
        let s = String::from_utf8(out).unwrap();
        assert!(
            s.contains("\x1b]12;#0102ff\x1b\\") && s.contains("\x1b[3 q"),
            "{s:?}"
        );
    }

    use super::*;
    use crate::render::Cell;
    use crossterm::event::KeyCode as C;

    fn cell(x: u16, y: u16, symbol: &str, style: Style) -> CellUpdate {
        CellUpdate {
            x,
            y,
            cell: Cell {
                symbol: symbol.into(),
                style,
            },
        }
    }

    fn paint_plain(
        out: &mut Vec<u8>,
        cells: &[CellUpdate],
        clear: bool,
        cursor: Option<(u16, u16)>,
        look: (CursorShape, Option<(u8, u8, u8)>, bool),
    ) {
        let mut placed = Vec::new();
        paint(
            out,
            cells,
            &[],
            80,
            clear,
            cursor,
            look,
            &[],
            &[],
            &mut placed,
            false,
        )
        .unwrap();
    }

    fn painted(shape: CursorShape) -> String {
        let mut out = Vec::new();
        paint_plain(&mut out, &[], false, None, (shape, None, false));
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn kitty_query_reply_parsed() {
        assert!(parse_kitty(b"\x1b_Gi=31;OK\x1b\\"));
        assert!(!parse_kitty(b"\x1b_Gi=31;EINVAL\x1b\\"));
        assert!(!parse_kitty(b"\x1b[?62;22c"));
    }

    #[test]
    fn paint_uploads_places_once_and_deletes() {
        use crate::graphics::{ImagePlacement, ImageUpload};
        let up = ImageUpload {
            id: 3,
            data: b"\x89PNG".to_vec(),
        };
        let p = ImagePlacement {
            id: 3,
            x: 2,
            y: 1,
            cols: 10,
            rows: 5,
            z: 0,
            px: (10, 10),
        };
        let look = (CursorShape::Block, None, false);
        let mut placed = Vec::new();
        let mut out = Vec::new();
        paint(
            &mut out,
            &[],
            &[],
            80,
            false,
            None,
            look,
            &[up],
            &[p],
            &mut placed,
            true,
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("\x1b_Ga=t,f=100,i=3"), "{s:?}");
        assert!(s.contains("\x1b_Ga=p,i=3,p=1,c=10,r=5"), "{s:?}");
        // Unchanged placement: nothing re-sent.
        let mut out = Vec::new();
        paint(
            &mut out,
            &[],
            &[],
            80,
            false,
            None,
            look,
            &[],
            &[p],
            &mut placed,
            true,
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(!s.contains("\x1b_G"), "{s:?}");
        // Removed: placement deleted, data kept.
        let mut out = Vec::new();
        paint(
            &mut out,
            &[],
            &[],
            80,
            false,
            None,
            look,
            &[],
            &[],
            &mut placed,
            true,
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("\x1b_Ga=d,d=I,i=3"), "{s:?}");
        assert!(placed.is_empty());
        // Without graphics support nothing is emitted at all.
        let mut out = Vec::new();
        paint(
            &mut out,
            &[],
            &[],
            80,
            false,
            None,
            look,
            &[],
            &[p],
            &mut placed,
            false,
        )
        .unwrap();
        assert!(!String::from_utf8(out).unwrap().contains("\x1b_G"));
        assert!(placed.is_empty());
    }

    #[test]
    fn paint_emits_selection_bg_and_bar_cursor() {
        let mut out = Vec::new();
        let st = Style {
            bg: Color::Indexed(238),
            ..Default::default()
        };
        paint_plain(
            &mut out,
            &[cell(0, 0, "a", st)],
            false,
            Some((1, 0)),
            (CursorShape::Bar, None, false),
        );
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("\x1b[48;5;238m"));
        assert!(s.contains("\x1b[6 q"));
    }

    #[test]
    fn paint_emits_rgb_and_italic() {
        let mut out = Vec::new();
        let st = Style {
            fg: Color::Rgb(1, 2, 3),
            italic: true,
            ..Default::default()
        };
        paint_plain(
            &mut out,
            &[cell(0, 0, "a", st)],
            false,
            None,
            (CursorShape::Bar, None, false),
        );
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("\x1b[38;2;1;2;3m"));
        assert!(s.contains("\x1b[3m"));
    }

    #[test]
    fn paint_skips_moveto_for_consecutive_cells() {
        let mut out = Vec::new();
        let cells = [
            cell(0, 0, "a", Style::default()),
            cell(1, 0, "b", Style::default()),
        ];
        paint_plain(
            &mut out,
            &cells,
            false,
            None,
            (CursorShape::Block, None, false),
        );
        assert_eq!(
            String::from_utf8(out).unwrap().matches("\x1b[1;").count(),
            1
        );
    }

    #[test]
    fn paint_wide_glyph_then_next_cell_skips_moveto() {
        let mut out = Vec::new();
        let d = Style::default();
        let cells = [cell(0, 0, "世", d), cell(1, 0, "", d), cell(2, 0, "b", d)];
        paint_plain(
            &mut out,
            &cells,
            false,
            None,
            (CursorShape::Block, None, false),
        );
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s.matches("\x1b[1;").count(), 1);
        assert!(s.contains("世b"));
    }

    #[test]
    fn paint_resets_attributes_between_styles() {
        let mut out = Vec::new();
        let bold = Style {
            bold: true,
            ..Default::default()
        };
        let cells = [
            cell(0, 0, "a", bold),
            cell(1, 0, "b", bold),
            cell(2, 0, "c", Style::default()),
        ];
        paint_plain(
            &mut out,
            &cells,
            false,
            None,
            (CursorShape::Block, None, false),
        );
        let s = String::from_utf8(out).unwrap();
        // One style for "ab", then a reset before "c".
        let (a, c) = (s.find('a').unwrap(), s.find('c').unwrap());
        assert_eq!(s[..a].matches("\x1b[1m").count(), 1);
        assert!(s[a..].starts_with("ab"));
        assert!(s[a..c].contains("\x1b[0m"));
        assert!(!s[a..c].contains("\x1b[1m"));
    }

    #[test]
    fn only_ctrl_z_suspends() {
        assert!(is_suspend(&Key::ctrl('z')));
        assert!(!is_suspend(&Key::ctrl('Z')));
        assert!(!is_suspend(&Key::char('z')));
    }

    #[test]
    fn paint_block_and_underline_shapes() {
        assert!(painted(CursorShape::Block).contains("\x1b[2 q"));
        assert!(painted(CursorShape::Underline).contains("\x1b[4 q"));
    }

    #[test]
    fn mismatch_hint_names_session_and_pkill() {
        let h = mismatch_hint("work");
        assert!(h.contains("session 'work'"));
        assert!(h.contains("pkill -f 'neo --server --session work'"));
    }

    #[test]
    fn list_sessions_probes_sockets() {
        use std::os::unix::net::UnixListener;
        let tmp = tempfile::tempdir().unwrap();
        let _live = UnixListener::bind(tmp.path().join("work.sock")).unwrap();
        let _bad_name = UnixListener::bind(tmp.path().join("a b.sock")).unwrap();
        std::fs::write(tmp.path().join("stale.sock"), "").unwrap();
        assert_eq!(
            list_sessions_in(tmp.path()).unwrap(),
            vec!["work".to_string()]
        );
        assert!(
            list_sessions_in(&tmp.path().join("missing"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn kill_server_without_server_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let err = kill_server_at(&tmp.path().join("none.sock"), "work", false).unwrap_err();
        assert_eq!(err.to_string(), "no neo server running for session work");
    }

    #[test]
    fn shifted_char_normalized() {
        let ev = KeyEvent::new(C::Char('Q'), KeyModifiers::SHIFT);
        assert_eq!(key_from_crossterm(ev), Some(Key::char('Q')));
    }

    #[test]
    fn ctrl_shift_char() {
        let ev = KeyEvent::new(C::Char('S'), KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(key_from_crossterm(ev), Some(Key::ctrl('S')));
    }

    #[test]
    fn kitty_shifted_letters_are_uppercase() {
        // CSI 115;6u: crossterm gives the base letter plus shift.
        let ev = KeyEvent::new(C::Char('s'), KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(key_from_crossterm(ev), Some(Key::ctrl('S')));
        let ev = KeyEvent::new(C::Char('u'), KeyModifiers::ALT | KeyModifiers::SHIFT);
        assert_eq!(
            key_from_crossterm(ev),
            Some(crate::core::keyparse::parse_keys("alt-U").unwrap()[0])
        );
        // CSI 13;3u.
        let ev = KeyEvent::new(C::Enter, KeyModifiers::ALT);
        assert_eq!(
            key_from_crossterm(ev),
            Some(crate::core::keyparse::parse_keys("alt-enter").unwrap()[0])
        );
    }

    #[test]
    fn legacy_ctrl_backslash_is_not_ctrl_4() {
        let ev = KeyEvent::new(C::Char('4'), KeyModifiers::CONTROL);
        assert_eq!(key_from_crossterm(ev), Some(Key::ctrl('\\')));
        let ev = KeyEvent::new(C::Char('4'), KeyModifiers::NONE);
        assert_eq!(key_from_crossterm(ev), Some(Key::char('4')));
    }

    #[test]
    fn release_ignored() {
        let mut ev = KeyEvent::new(C::Char('a'), KeyModifiers::NONE);
        ev.kind = KeyEventKind::Release;
        assert_eq!(key_from_crossterm(ev), None);
    }

    #[test]
    fn shift_kept_for_non_char_and_alt_mapped() {
        let ev = KeyEvent::new(C::Up, KeyModifiers::SHIFT | KeyModifiers::ALT);
        let k = key_from_crossterm(ev).unwrap();
        assert!(k.mods.shift && k.mods.alt && !k.mods.ctrl);
        assert_eq!(k.code, KeyCode::Up);
    }

    #[test]
    fn backtab_carries_no_shift() {
        let ev = KeyEvent::new(C::BackTab, KeyModifiers::SHIFT);
        let k = key_from_crossterm(ev).unwrap();
        assert_eq!(k.code, KeyCode::BackTab);
        assert!(!k.mods.shift);
    }

    #[test]
    fn env_collection_known_names_only() {
        use std::os::unix::ffi::OsStringExt;
        let os = |s: &str| OsString::from(s);
        let vars = vec![
            (os("NEO_TAB_WIDTH"), os("2")),
            (os("NEO_BOGUS"), os("1")),
            (os("neo_scrolloff"), os("3")),
            (os("HOME"), os("/h")),
            (os("NEO_INDENT_WIDTH"), OsString::from_vec(vec![0xff])),
            (OsString::from_vec(vec![b'N', 0xff]), os("1")),
            (os("NEO_SCROLLOFF"), os("7")),
        ];
        assert_eq!(
            collect_env(vars),
            vec![
                ("tab_width".to_string(), "2".to_string()),
                ("scrolloff".to_string(), "7".to_string()),
            ]
        );
    }

    #[test]
    fn terminal_env_parses_valid_fields() {
        let os = |s: &str| OsString::from(s);
        assert_eq!(terminal_env_from(vec![]), None);
        assert_eq!(terminal_env_from(vec![(os("NEO_TERMINAL"), os("0"))]), None);
        // Bare NEO_TERMINAL=1 without NEO_SOCKET is ignored (e.g. inherited env).
        assert_eq!(terminal_env_from(vec![(os("NEO_TERMINAL"), os("1"))]), None);
        assert_eq!(
            terminal_env_from(vec![
                (os("NEO_TERMINAL"), os("1")),
                (os("NEO_SESSION"), os("work")),
                (os("NEO_SOCKET"), os("/run/user/1000/neo/work.sock")),
                (os("NEO_TERM_BUF"), os("42")),
            ]),
            Some(TerminalEnv {
                session: Some("work".into()),
                socket: PathBuf::from("/run/user/1000/neo/work.sock"),
                term_buf: Some(42),
            })
        );
        // Relative socket disables terminal routing entirely.
        assert_eq!(
            terminal_env_from(vec![
                (os("NEO_TERMINAL"), os("1")),
                (os("NEO_SESSION"), os("bad/name")),
                (os("NEO_SOCKET"), os("relative.sock")),
                (os("NEO_TERM_BUF"), os("abc")),
            ]),
            None
        );
        // Invalid session name and non-numeric buf id are ignored when socket is valid.
        assert_eq!(
            terminal_env_from(vec![
                (os("NEO_TERMINAL"), os("1")),
                (os("NEO_SESSION"), os("bad/name")),
                (os("NEO_SOCKET"), os("/run/user/1000/neo/work.sock")),
                (os("NEO_TERM_BUF"), os("abc")),
            ]),
            Some(TerminalEnv {
                session: None,
                socket: PathBuf::from("/run/user/1000/neo/work.sock"),
                term_buf: None,
            })
        );
    }

    #[test]
    fn set_flags_split_on_first_equals() {
        let ok = split_set_flags(&["tab_width=2".into(), "a=b=c".into(), "x=".into()]).unwrap();
        assert_eq!(
            ok,
            vec![
                ("tab_width".to_string(), "2".to_string()),
                ("a".to_string(), "b=c".to_string()),
                ("x".to_string(), String::new()),
            ]
        );
        let err = split_set_flags(&["tab_width".into()]).unwrap_err();
        assert_eq!(err, "--set expects name=value, got: tab_width");
    }

    #[test]
    fn unmapped_code_is_none() {
        let ev = KeyEvent::new(C::CapsLock, KeyModifiers::NONE);
        assert_eq!(key_from_crossterm(ev), None);
    }

    #[test]
    fn multi_cursor_reply_and_sequence() {
        assert_eq!(MULTI_CURSOR_QUERY, "\x1b[> q");
        assert!(parse_multi_cursors(
            b"\x1b[>1;2;3;29;30;40;100;101 q\x1b[?62c"
        ));
        assert!(!parse_multi_cursors(b"\x1b[>1;2;3 q\x1b[?62c"));
        assert!(!parse_multi_cursors(b"\x1b[> q\x1b[?62c"));
        assert!(!parse_multi_cursors(b"\x1b[?62c"));
        assert_eq!(
            extra_cursors_sequence(&[], Color::Indexed(0), Color::Indexed(248)),
            "\x1b[>0;4 q"
        );
        assert_eq!(
            extra_cursors_sequence(&[(4, 0), (0, 9)], Color::Indexed(0), Color::Indexed(248)),
            "\x1b[>0;4 q\x1b[>30;5:0 q\x1b[>40;5:248 q\x1b[>29;2:1:5:10:1 q"
        );
        assert_eq!(
            extra_cursors_sequence(&[(1, 2)], Color::Reset, Color::Rgb(10, 20, 30)),
            "\x1b[>0;4 q\x1b[>30;0 q\x1b[>40;2:10:20:30 q\x1b[>29;2:3:2 q"
        );
    }

    #[test]
    fn parse_scroll_margins_replies() {
        assert!(parse_scroll_margins(b"\x1b[?69;1$y"));
        assert!(parse_scroll_margins(b"\x1b[?69;2$y\x1b_Gi=31;OK\x1b\\"));
        assert!(!parse_scroll_margins(b"\x1b[?69;0$y"));
        assert!(!parse_scroll_margins(b"\x1b[?69;4$y"));
        assert!(!parse_scroll_margins(b""));
    }

    #[test]
    fn paint_emits_decstbm_and_decslrm_with_safe_reset_order() {
        use crate::core::layout::Rect;
        use crate::render::ScrollOp;
        let look = (CursorShape::Block, None, false);
        let mut placed = Vec::new();

        // Full-width op uses DECSTBM + SU + `CSI r` without DECLRMM.
        let mut out_full = Vec::new();
        paint(
            &mut out_full,
            &[cell(0, 19, "X", Style::default())],
            &[ScrollOp {
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: 80,
                    height: 20,
                },
                by: 2,
            }],
            80,
            false,
            None,
            look,
            &[],
            &[],
            &mut placed,
            false,
        )
        .unwrap();
        let s = String::from_utf8(out_full).unwrap();
        let decstbm = s.find("\x1b[1;20r\x1b[2S\x1b[r").expect("DECSTBM+SU+reset");
        let x_pos = s.find('X').expect("exposed cell after scroll");
        assert!(decstbm < x_pos, "{s:?}");
        assert!(!s.contains("?69h"), "{s:?}");

        // Narrow op uses `?69h`, DECSLRM, DECSTBM, SD, then `CSI r`, `CSI s`, `?69l` (in that exact order!).
        let mut out_narrow = Vec::new();
        paint(
            &mut out_narrow,
            &[cell(41, 1, "Y", Style::default())],
            &[ScrollOp {
                rect: Rect {
                    x: 41,
                    y: 1,
                    width: 39,
                    height: 18,
                },
                by: -3,
            }],
            80,
            false,
            None,
            look,
            &[],
            &[],
            &mut placed,
            false,
        )
        .unwrap();
        let s = String::from_utf8(out_narrow).unwrap();
        let decslrm = s
            .find("\x1b[?69h\x1b[42;80s\x1b[2;19r\x1b[3T\x1b[r\x1b[s\x1b[?69l")
            .expect("DECSLRM+DECSTBM+SD+ordered reset");
        let y_pos = s.find('Y').expect("exposed cell after scroll");
        assert!(decslrm < y_pos, "{s:?}");
    }

    #[test]
    fn paint_scroll_ops_vt_roundtrip_random_vsplits() {
        use crate::core::layout::Rect;
        use crate::render::{Grid, ScrollRegion, detect_scroll_ops};
        use crate::term::screen::Screen;

        let mut seed: u64 = 0x5EED_C0DE_1610_0001;
        let mut next = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let make_row = |w: usize, label: usize, style: Style, g: &mut Grid, x0: u16, y: u16| {
            let text = format!("L{label:04}_abcdefghijklmnop");
            g.put_line(x0, y, w as u16, &text, style, 4);
        };

        for case in 0..30u32 {
            let width = 40 + (next() % 45) as u16;
            let height = 12 + (next() % 18) as u16;
            let single = case % 3 == 0;
            let allow_margins = !single || (case % 2 == 0);

            let (regions, shift_targets): (Vec<ScrollRegion>, Vec<(usize, isize)>) = if single {
                let r = Rect {
                    x: 0,
                    y: 0,
                    width,
                    height: height - 1,
                };
                let by = match (next() % 5) as isize {
                    0 => 1,
                    1 => -1,
                    2 => 2,
                    3 => -3,
                    _ => 4,
                };
                (
                    vec![ScrollRegion {
                        rect: r,
                        text_rect: Rect {
                            x: r.x + 3,
                            width: r.width - 3,
                            ..r
                        },
                    }],
                    vec![(0, by)],
                )
            } else {
                let split = (width / 3) + (next() % (width as u64 / 3)) as u16;
                let h_top = height - 1;
                let r1 = Rect {
                    x: 0,
                    y: 0,
                    width: split,
                    height: h_top,
                };
                let r2 = Rect {
                    x: split + 1,
                    y: 0,
                    width: width - split - 1,
                    height: h_top,
                };
                let mut shifts = Vec::new();
                if (next() % 2) == 0 {
                    shifts.push((0, if next() % 2 == 0 { 1 } else { -2 }));
                }
                if shifts.is_empty() || (next() % 2) == 0 {
                    shifts.push((1, if next() % 2 == 0 { -1 } else { 3 }));
                }
                (
                    vec![
                        ScrollRegion {
                            rect: r1,
                            text_rect: Rect {
                                x: r1.x + 3,
                                width: r1.width - 3,
                                ..r1
                            },
                        },
                        ScrollRegion {
                            rect: r2,
                            text_rect: Rect {
                                x: r2.x + 3,
                                width: r2.width - 3,
                                ..r2
                            },
                        },
                    ],
                    shifts,
                )
            };

            let st_a = Style {
                fg: Color::Indexed(2),
                ..Default::default()
            };
            let st_b = Style {
                fg: Color::Rgb(120, 180, 240),
                italic: true,
                ..Default::default()
            };

            let mut old = Grid::new(width, height);
            let mut base_offsets = vec![100isize; regions.len()];
            for (idx, reg) in regions.iter().enumerate() {
                for y in 0..reg.rect.height {
                    let row_id = (base_offsets[idx] + y as isize) as usize;
                    make_row(
                        reg.rect.width as usize,
                        row_id,
                        if row_id.is_multiple_of(2) { st_a } else { st_b },
                        &mut old,
                        reg.rect.x,
                        reg.rect.y + y,
                    );
                }
            }
            if !single {
                let sep_x = regions[0].rect.width;
                for y in 0..(height - 1) {
                    old.put(sep_x, y, "│", Style::default());
                }
            }
            old.put_line(0, height - 1, width, " STATUS ", st_a, 4);

            let mut new = old.clone();
            for &(pane_idx, by) in &shift_targets {
                base_offsets[pane_idx] += by;
                let reg = &regions[pane_idx];
                for y in 0..reg.rect.height {
                    let row_id = (base_offsets[pane_idx] + y as isize) as usize;
                    make_row(
                        reg.rect.width as usize,
                        row_id,
                        if row_id.is_multiple_of(2) { st_a } else { st_b },
                        &mut new,
                        reg.rect.x,
                        reg.rect.y + y,
                    );
                }
            }

            let scrolls = detect_scroll_ops(&old, &new, &regions, allow_margins);
            assert!(!scrolls.is_empty(), "case {case} expected scroll ops");
            let mut shifted = old.clone();
            for op in &scrolls {
                shifted.shift(op.rect, op.by);
            }
            let diff = new.diff(&shifted);

            // Feed initial full frame + scrolled delta frame into our VT Screen model.
            let mut screen = Screen::new(width, height);
            let mut vt = Vec::new();
            vt.extend_from_slice(b"\x1b[?1049h");
            let mut placed = Vec::new();
            let look = (CursorShape::Block, None, false);
            paint(
                &mut vt,
                &old.diff(&Grid::new(0, 0)),
                &[],
                width,
                true,
                None,
                look,
                &[],
                &[],
                &mut placed,
                false,
            )
            .unwrap();
            paint(
                &mut vt,
                &diff,
                &scrolls,
                width,
                false,
                None,
                look,
                &[],
                &[],
                &mut placed,
                false,
            )
            .unwrap();
            screen.feed(&vt);

            for y in 0..height {
                let srow = screen.row_at(y as usize).expect("vt row");
                for x in 0..width {
                    let expected = new.get(x, y);
                    let got = &srow.cells[x as usize];
                    assert_eq!(
                        got.ch.to_string(),
                        expected.symbol,
                        "case {case} mismatch at ({x},{y}) scrolls={scrolls:?}"
                    );
                    assert_eq!(
                        got.style, expected.style,
                        "case {case} style mismatch at ({x},{y}) scrolls={scrolls:?}"
                    );
                }
            }
        }
    }
}
