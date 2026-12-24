use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::core::key::Key;
use crate::core::remote::{PeerSpace, PeerTarget, RemoteSpaceInfo};
use crate::core::session::SpaceRequest;
use crate::render::{CellUpdate, Color, CursorShape, ScrollOp};

/// Wire protocol version. Bump on any wire-type change.
pub const PROTOCOL_VERSION: u32 = 21;
pub const MAX_FRAME: u32 = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ClientMsg {
    Hello {
        cwd: PathBuf,
        space: SpaceRequest,
        files: Vec<PathBuf>,
        width: u16,
        height: u16,
        /// `NEO_*` option variables (lowercased option name, value).
        env: Vec<(String, String)>,
        /// `--set name=value` flags.
        cli: Vec<(String, String)>,
        /// The terminal answered the Kitty graphics query.
        graphics: bool,
        /// The terminal supports DECLRMM (`?69 h/l`) / DECSLRM margins.
        scroll_margins: bool,
        /// Client is running inside tmux or GNU screen.
        nested_mux: bool,
        /// The terminal speaks Kitty's multiple cursors protocol.
        multi_cursors: bool,
    },
    Key(Key),
    Resize {
        width: u16,
        height: u16,
        /// The client left and re-entered the alternate screen (suspend
        /// + `fg`): its image cache is gone and must be re-uploaded.
        images_lost: bool,
    },
    /// `neo --kill-server`; may be the only message on a connection.
    Shutdown {
        force: bool,
    },
    Mouse(crate::core::mouse::Mouse),
    /// `neo` invoked from inside a neo terminal buffer; may be the only
    /// message on a connection.
    Open {
        cwd: PathBuf,
        space: SpaceRequest,
        files: Vec<PathBuf>,
        term_buf: Option<u64>,
    },
    /// Request the server's list of spaces without attaching.
    ListSpaces,
    /// Push visible peer spaces and host label for the attached window.
    PeerSpaces {
        label: Option<String>,
        peers: Vec<PeerSpace>,
    },
    /// Detach the current window while keeping the transport open (standby).
    Detach,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ServerMsg {
    Draw {
        clear: bool,
        cells: Vec<CellUpdate>,
        cursor: Option<(u16, u16)>,
        cursor_shape: CursorShape,
        cursor_color: Color,
        cursor_blink: bool,
        /// Images placed over the cells (empty without Kitty graphics).
        images: Vec<crate::graphics::ImagePlacement>,
        /// Image data not yet uploaded to this client.
        uploads: Vec<crate::graphics::ImageUpload>,
        /// Terminal scroll operations to apply BEFORE `cells`.
        scrolls: Vec<ScrollOp>,
        /// Extra cursors the terminal draws (`multi_cursors` clients only).
        extra_cursors: Vec<(u16, u16)>,
        /// `CursorSecondary` fg/bg applied to `extra_cursors`.
        extra_cursor_fg: Color,
        extra_cursor_bg: Color,
    },
    Exit {
        error: Option<String>,
    },
    ClipboardSet {
        primary: bool,
        text: String,
    },
    /// Reply to `ClientMsg::ListSpaces`.
    Spaces {
        session: String,
        spaces: Vec<RemoteSpaceInfo>,
    },
    /// Ask the hub proxy to switch this client to another peer or back to local.
    SwitchPeer(PeerTarget),
    /// The client explicitly detached (`:qa`, `:detach`, `:q` on last pane):
    /// exit the local `neo` client while keeping the remote server running.
    DetachClient,
    /// The server is restarting (`:restart`): once the connection closes,
    /// re-run `neo` and reattach to `space`.
    Restart {
        space: String,
    },
    /// The window's `mouse` option: capture the mouse, or leave it to the
    /// terminal emulator (its own selection). Sent when it changes.
    MouseCapture(bool),
}

pub fn handshake(stream: &mut (impl Read + Write)) -> io::Result<()> {
    // If the peer already closed, the write fails with BrokenPipe; the read
    // below then reports the peer's EOF (or any version it managed to send).
    let sent = stream
        .write_all(&PROTOCOL_VERSION.to_le_bytes())
        .and_then(|()| stream.flush());
    match sent {
        Err(e)
            if !matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            return Err(e);
        }
        _ => {}
    }
    let mut buf = [0u8; 4];
    stream.read_exact(&mut buf)?;
    let peer = u32::from_le_bytes(buf);
    if peer != PROTOCOL_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "protocol mismatch: peer {peer}, ours {PROTOCOL_VERSION}; quit the running neo session and retry"
            ),
        ));
    }
    Ok(())
}

pub fn write_msg<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = postcard::to_stdvec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let len = u32::try_from(body.len())
        .ok()
        .filter(|&l| l <= MAX_FRAME)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&body);
    w.write_all(&frame)?;
    w.flush()
}

pub fn read_msg<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<Option<T>> {
    let mut prefix = [0u8; 4];
    let mut got = 0;
    while got < prefix.len() {
        match r.read(&mut prefix[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes(prefix);
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes exceeds maximum of {MAX_FRAME}"),
        ));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)?;
    postcard::from_bytes(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Cell, Color, CursorShape, Style};
    use std::io::{Cursor, ErrorKind};
    use std::os::unix::net::UnixStream;

    fn hello() -> ClientMsg {
        ClientMsg::Hello {
            cwd: "/tmp/x".into(),
            space: SpaceRequest::Named("a".into()),
            files: vec!["/tmp/x/f.txt".into()],
            width: 80,
            height: 24,
            env: vec![("tab_width".into(), "2".into())],
            cli: vec![("scrolloff".into(), "1".into())],
            graphics: true,
            scroll_margins: true,
            nested_mux: false,
            multi_cursors: false,
        }
    }

    #[test]
    fn roundtrip_messages() {
        let draw = ServerMsg::Draw {
            clear: true,
            cells: vec![CellUpdate {
                x: 1,
                y: 2,
                cell: Cell {
                    symbol: "é".into(),
                    style: Default::default(),
                },
            }],
            cursor: Some((3, 4)),
            cursor_shape: CursorShape::Bar,
            cursor_color: Color::Indexed(2),
            cursor_blink: true,
            images: vec![],
            uploads: vec![],
            scrolls: vec![],
            extra_cursors: vec![(5, 6)],
            extra_cursor_fg: Color::Indexed(0),
            extra_cursor_bg: Color::Rgb(1, 2, 3),
        };
        let mut buf = Vec::new();
        write_msg(&mut buf, &ClientMsg::Key(Key::ctrl('w'))).unwrap();
        write_msg(&mut buf, &hello()).unwrap();
        write_msg(
            &mut buf,
            &ClientMsg::Resize {
                width: 1,
                height: 2,
                images_lost: true,
            },
        )
        .unwrap();
        write_msg(&mut buf, &ClientMsg::Shutdown { force: true }).unwrap();
        write_msg(
            &mut buf,
            &ClientMsg::Open {
                cwd: "/tmp/x".into(),
                space: SpaceRequest::Auto,
                files: vec!["/tmp/x/a.rs".into()],
                term_buf: Some(7),
            },
        )
        .unwrap();
        let space_info = RemoteSpaceInfo {
            id: 2,
            name: "app".into(),
            root: "/srv/app".into(),
            modified: true,
            windows: 1,
            attached: 1,
            buffers: 3,
            branch: Some("main".into()),
            last_used: Some(42),
        };
        let peer_space = PeerSpace {
            host: crate::core::remote::PeerHost::Remote("dev".into()),
            session: "work".into(),
            space: space_info.clone(),
        };
        let switch = ServerMsg::SwitchPeer(PeerTarget {
            host: crate::core::remote::PeerHost::Local,
            space: Some("main".into()),
        });
        let spaces_msg = ServerMsg::Spaces {
            session: "default".into(),
            spaces: vec![space_info],
        };
        let peer_msg = ClientMsg::PeerSpaces {
            label: Some("dev".into()),
            peers: vec![peer_space],
        };
        write_msg(&mut buf, &peer_msg).unwrap();
        write_msg(&mut buf, &ClientMsg::ListSpaces).unwrap();
        write_msg(&mut buf, &ClientMsg::Detach).unwrap();
        write_msg(&mut buf, &draw).unwrap();
        write_msg(
            &mut buf,
            &ServerMsg::Exit {
                error: Some("e".into()),
            },
        )
        .unwrap();
        write_msg(
            &mut buf,
            &ServerMsg::ClipboardSet {
                primary: true,
                text: "clip".into(),
            },
        )
        .unwrap();
        write_msg(&mut buf, &spaces_msg).unwrap();
        write_msg(&mut buf, &switch).unwrap();
        write_msg(&mut buf, &ServerMsg::DetachClient).unwrap();
        let mut cur = Cursor::new(buf);
        assert_eq!(
            read_msg::<ClientMsg>(&mut cur).unwrap(),
            Some(ClientMsg::Key(Key::ctrl('w')))
        );
        assert_eq!(read_msg::<ClientMsg>(&mut cur).unwrap(), Some(hello()));
        assert_eq!(
            read_msg::<ClientMsg>(&mut cur).unwrap(),
            Some(ClientMsg::Resize {
                width: 1,
                height: 2,
                images_lost: true
            })
        );
        assert_eq!(
            read_msg::<ClientMsg>(&mut cur).unwrap(),
            Some(ClientMsg::Shutdown { force: true })
        );
        assert_eq!(
            read_msg::<ClientMsg>(&mut cur).unwrap(),
            Some(ClientMsg::Open {
                cwd: "/tmp/x".into(),
                space: SpaceRequest::Auto,
                files: vec!["/tmp/x/a.rs".into()],
                term_buf: Some(7),
            })
        );
        assert_eq!(read_msg::<ClientMsg>(&mut cur).unwrap(), Some(peer_msg));
        assert_eq!(
            read_msg::<ClientMsg>(&mut cur).unwrap(),
            Some(ClientMsg::ListSpaces)
        );
        assert_eq!(
            read_msg::<ClientMsg>(&mut cur).unwrap(),
            Some(ClientMsg::Detach)
        );
        assert_eq!(read_msg::<ServerMsg>(&mut cur).unwrap(), Some(draw));
        assert_eq!(
            read_msg::<ServerMsg>(&mut cur).unwrap(),
            Some(ServerMsg::Exit {
                error: Some("e".into())
            })
        );
        assert_eq!(
            read_msg::<ServerMsg>(&mut cur).unwrap(),
            Some(ServerMsg::ClipboardSet {
                primary: true,
                text: "clip".into(),
            })
        );
        assert_eq!(read_msg::<ServerMsg>(&mut cur).unwrap(), Some(spaces_msg));
        assert_eq!(read_msg::<ServerMsg>(&mut cur).unwrap(), Some(switch));
        assert_eq!(
            read_msg::<ServerMsg>(&mut cur).unwrap(),
            Some(ServerMsg::DetachClient)
        );
        assert_eq!(read_msg::<ServerMsg>(&mut cur).unwrap(), None);
    }

    /// If this fails, the wire format changed: bump PROTOCOL_VERSION and update these bytes.
    #[test]
    fn wire_format_snapshot() {
        assert_eq!(PROTOCOL_VERSION, 21);
        let enc = |m: &dyn erased::Ser| m.bytes();
        let hello = ClientMsg::Hello {
            cwd: "/p".into(),
            space: SpaceRequest::Auto,
            files: vec![],
            width: 80,
            height: 24,
            env: vec![("a".into(), "b".into())],
            cli: vec![],
            graphics: false,
            scroll_margins: false,
            nested_mux: false,
            multi_cursors: false,
        };
        let draw = ServerMsg::Draw {
            clear: true,
            cells: vec![CellUpdate {
                x: 1,
                y: 2,
                cell: Cell {
                    symbol: "a".into(),
                    style: Style {
                        fg: Color::Rgb(1, 2, 3),
                        italic: true,
                        ..Default::default()
                    },
                },
            }],
            cursor: Some((3, 4)),
            cursor_shape: CursorShape::Bar,
            cursor_color: Color::Indexed(2),
            cursor_blink: true,
            images: vec![],
            uploads: vec![],
            scrolls: vec![],
            extra_cursors: vec![],
            extra_cursor_fg: Color::Reset,
            extra_cursor_bg: Color::Reset,
        };
        assert_eq!(
            enc(&hello),
            &[0, 2, 47, 112, 0, 0, 80, 24, 1, 1, 97, 1, 98, 0, 0, 0, 0, 0][..],
            "Hello"
        );
        assert_eq!(
            enc(&ClientMsg::Key(Key::ctrl('w'))),
            &[1, 0, 1, 119, 1, 0, 0][..],
            "Key"
        );
        assert_eq!(
            enc(&ClientMsg::Shutdown { force: true }),
            &[3, 1][..],
            "Shutdown"
        );
        assert_eq!(
            enc(&ClientMsg::Mouse(crate::core::mouse::Mouse {
                kind: crate::core::mouse::MouseKind::Drag,
                x: 5,
                y: 200,
            })),
            &[4, 1, 5, 200, 1][..],
            "Mouse"
        );
        assert_eq!(
            enc(&ClientMsg::Mouse(crate::core::mouse::Mouse {
                kind: crate::core::mouse::MouseKind::Right,
                x: 0,
                y: 0,
            })),
            &[4, 5, 0, 0][..],
            "Mouse right"
        );
        assert_eq!(
            enc(&ClientMsg::Open {
                cwd: "/p".into(),
                space: SpaceRequest::Auto,
                files: vec!["/p/a".into()],
                term_buf: Some(7),
            }),
            &[5, 2, 47, 112, 0, 1, 4, 47, 112, 47, 97, 1, 7][..],
            "Open"
        );
        assert_eq!(
            enc(&draw),
            &[
                0, 1, 1, 1, 2, 1, 97, 2, 1, 2, 3, 0, 0, 0, 1, 0, 0, 0, 0, 1, 3, 4, 1, 1, 2, 1, 0,
                0, 0, 0, 0, 0
            ][..],
            "Draw"
        );
        assert_eq!(enc(&ServerMsg::Exit { error: None }), &[1, 0][..], "Exit");
        assert_eq!(
            enc(&ServerMsg::ClipboardSet {
                primary: false,
                text: "hi".into(),
            }),
            &[2, 0, 2, 104, 105][..],
            "ClipboardSet"
        );
        assert_eq!(enc(&ClientMsg::ListSpaces), &[6][..], "ListSpaces");
        assert_eq!(
            enc(&ClientMsg::PeerSpaces {
                label: None,
                peers: vec![],
            }),
            &[7, 0, 0][..],
            "PeerSpaces"
        );
        assert_eq!(enc(&ClientMsg::Detach), &[8][..], "Detach");
        assert_eq!(
            enc(&ServerMsg::Spaces {
                session: "d".into(),
                spaces: vec![],
            }),
            &[3, 1, 100, 0][..],
            "Spaces"
        );
        assert_eq!(
            enc(&ServerMsg::SwitchPeer(PeerTarget {
                host: crate::core::remote::PeerHost::Local,
                space: None,
            })),
            &[4, 0, 0][..],
            "SwitchPeer"
        );
        assert_eq!(enc(&ServerMsg::DetachClient), &[5][..], "DetachClient");
        assert_eq!(
            enc(&ServerMsg::MouseCapture(false)),
            &[7, 0][..],
            "MouseCapture"
        );
    }

    mod erased {
        pub trait Ser {
            fn bytes(&self) -> Vec<u8>;
        }
        impl<T: serde::Serialize> Ser for T {
            fn bytes(&self) -> Vec<u8> {
                postcard::to_stdvec(self).unwrap()
            }
        }
    }

    #[test]
    fn clean_eof_is_none() {
        assert_eq!(
            read_msg::<ClientMsg>(&mut Cursor::new(vec![])).unwrap(),
            None
        );
    }

    #[test]
    fn partial_prefix_is_error() {
        let err = read_msg::<ClientMsg>(&mut Cursor::new(vec![1u8, 0])).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
    }

    #[test]
    fn truncated_body_is_error() {
        let mut buf = 10u32.to_le_bytes().to_vec();
        buf.extend_from_slice(&[0, 1, 2]);
        let err = read_msg::<ClientMsg>(&mut Cursor::new(buf)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
    }

    #[test]
    fn oversize_frame_rejected() {
        let buf = (MAX_FRAME + 1).to_le_bytes().to_vec();
        let err = read_msg::<ClientMsg>(&mut Cursor::new(buf)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn garbage_body_rejected() {
        let mut buf = 3u32.to_le_bytes().to_vec();
        buf.extend_from_slice(&[0xff; 3]);
        let err = read_msg::<ClientMsg>(&mut Cursor::new(buf)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn handshake_matching_ok() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || handshake(&mut b));
        let ra = handshake(&mut a);
        let rb = t.join().unwrap();
        assert!(ra.is_ok() && rb.is_ok());
    }

    #[test]
    fn handshake_mismatch_errors() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        b.write_all(&999u32.to_le_bytes()).unwrap();
        let err = handshake(&mut a).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("protocol mismatch"));
        assert!(err.to_string().contains("peer 999"));
    }

    #[test]
    fn handshake_peer_closed_is_eof() {
        let (mut a, b) = UnixStream::pair().unwrap();
        drop(b);
        let err = handshake(&mut a).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
    }
}
