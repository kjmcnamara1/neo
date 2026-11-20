use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{Event, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

use crate::core::key::{Key, KeyCode, Modifiers};
use crate::core::session::SpaceRequest;
use crate::paths::{log_path, normalize_path, socket_path};
use crate::protocol::{ClientMsg, ServerMsg, handshake, read_msg, write_msg};

pub struct ClientArgs {
    pub session: String,
    pub space: SpaceRequest,
    pub files: Vec<PathBuf>,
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
    let exe = std::env::current_exe().context("cannot locate neo executable")?;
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
    let code = match ev.code {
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
            shift: !is_char && ev.modifiers.contains(KeyModifiers::SHIFT),
        },
    })
}

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Restores the terminal. Idempotent: only the first call after entering acts.
fn restore_terminal() {
    if TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = io::stdout();
        let _ = queue!(out, LeaveAlternateScreen, Show);
        let _ = out.flush();
        let _ = disable_raw_mode();
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<TerminalGuard> {
        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
        let mut out = io::stdout();
        if let Err(e) = queue!(out, EnterAlternateScreen).and_then(|()| out.flush()) {
            restore_terminal();
            return Err(e);
        }
        Ok(TerminalGuard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn paint(
    clear: bool,
    cells: &[crate::render::CellUpdate],
    cursor: Option<(u16, u16)>,
) -> io::Result<()> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if clear {
        queue!(out, Clear(ClearType::All))?;
    }
    for c in cells {
        if !c.cell.symbol.is_empty() {
            queue!(out, MoveTo(c.x, c.y), Print(&c.cell.symbol))?;
        }
    }
    match cursor {
        Some((x, y)) => queue!(out, MoveTo(x, y), Show)?,
        None => queue!(out, Hide)?,
    }
    out.flush()
}

fn mismatch_hint(session: &str) -> String {
    format!(
        "the running neo server for session '{session}' was built from a different version; stop it with: pkill -f 'neo --server --session {session}'"
    )
}

pub fn run(args: ClientArgs) -> anyhow::Result<()> {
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
    write_msg(
        &mut stream,
        &ClientMsg::Hello {
            cwd,
            space: args.space,
            files,
            width,
            height,
        },
    )?;

    let _guard = TerminalGuard::enter()?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    let mut writer = stream.try_clone()?;
    // Exits with the process; no join needed.
    std::thread::spawn(move || {
        while let Ok(ev) = crossterm::event::read() {
            let msg = match ev {
                Event::Key(k) => match key_from_crossterm(k) {
                    Some(key) => ClientMsg::Key(key),
                    None => continue,
                },
                Event::Resize(width, height) => ClientMsg::Resize { width, height },
                _ => continue,
            };
            if write_msg(&mut writer, &msg).is_err() {
                break;
            }
        }
    });

    loop {
        match read_msg::<ServerMsg>(&mut stream) {
            Ok(Some(ServerMsg::Draw {
                clear,
                cells,
                cursor,
                ..
            })) => {
                paint(clear, &cells, cursor)?;
            }
            Ok(Some(ServerMsg::Exit { error })) => {
                restore_terminal();
                return match error {
                    Some(e) => Err(anyhow!(e)),
                    None => Ok(()),
                };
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
    use super::*;
    use crossterm::event::KeyCode as C;

    #[test]
    fn mismatch_hint_names_session_and_pkill() {
        let h = mismatch_hint("work");
        assert!(h.contains("session 'work'"));
        assert!(h.contains("pkill -f 'neo --server --session work'"));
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
    fn unmapped_code_is_none() {
        let ev = KeyEvent::new(C::CapsLock, KeyModifiers::NONE);
        assert_eq!(key_from_crossterm(ev), None);
    }
}
