use std::path::{Path, PathBuf};

use super::ids::BufferId;

#[derive(thiserror::Error, Debug)]
pub enum OpenError {
    #[error("is a directory")]
    IsDirectory,
    #[error("not a regular file")]
    NotRegular,
    #[error("not valid UTF-8")]
    InvalidUtf8,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub struct Buffer {
    pub id: BufferId,
    pub path: Option<PathBuf>,
    pub text: ropey::Rope,
}

impl Buffer {
    pub fn scratch(id: BufferId) -> Buffer {
        Buffer {
            id,
            path: None,
            text: ropey::Rope::new(),
        }
    }

    /// `path` must already be normalized. A missing file yields an empty
    /// buffer carrying that path.
    pub fn open(id: BufferId, path: &Path) -> Result<Buffer, OpenError> {
        let text = match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => return Err(OpenError::IsDirectory),
            Ok(meta) if !meta.is_file() => return Err(OpenError::NotRegular),
            Ok(_) => {
                let bytes = std::fs::read(path)?;
                let s = String::from_utf8(bytes).map_err(|_| OpenError::InvalidUtf8)?;
                ropey::Rope::from_str(&s)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ropey::Rope::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Buffer {
            id,
            path: Some(path.to_path_buf()),
            text,
        })
    }

    pub fn line_count(&self) -> usize {
        self.text.len_lines()
    }

    /// Line `idx` without its trailing `\n` or `\r\n`; out of range gives "".
    pub fn line(&self, idx: usize) -> String {
        if idx >= self.text.len_lines() {
            return String::new();
        }
        let mut s = self.text.line(idx).to_string();
        if s.ends_with('\n') {
            s.pop();
            if s.ends_with('\r') {
                s.pop();
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_strips_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.txt");
        std::fs::write(&p, "a\r\nb\n").unwrap();
        let buf = Buffer::open(BufferId(1), &p).unwrap();
        assert_eq!(buf.line(0), "a");
        assert_eq!(buf.line(1), "b");
        assert_eq!(buf.line(9), "");
    }

    #[test]
    fn open_missing_file_is_empty_with_path() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("missing.txt");
        let buf = Buffer::open(BufferId(1), &p).unwrap();
        assert_eq!(buf.path.as_deref(), Some(p.as_path()));
        assert_eq!(buf.text.len_chars(), 0);
    }

    #[test]
    fn open_directory_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Buffer::open(BufferId(1), dir.path()),
            Err(OpenError::IsDirectory)
        ));
    }

    #[test]
    fn open_invalid_utf8_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bin");
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        assert!(matches!(
            Buffer::open(BufferId(1), &p),
            Err(OpenError::InvalidUtf8)
        ));
    }

    #[test]
    fn scratch_has_one_empty_line() {
        let b = Buffer::scratch(BufferId(2));
        assert!(b.path.is_none());
        assert_eq!(b.line_count(), 1);
        assert_eq!(b.line(0), "");
    }

    #[test]
    fn open_rejects_fifo_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &p,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert!(matches!(
            Buffer::open(BufferId(1), &p),
            Err(OpenError::NotRegular)
        ));
    }
}
