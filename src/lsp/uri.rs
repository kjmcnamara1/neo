//! `file://` URIs for absolute paths.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

fn unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
}

/// `path` must be absolute. Every byte outside `A-Za-z0-9-._~/` is
/// percent-encoded.
pub fn path_to_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if unreserved(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path of a `file:` URI with an empty or `localhost` host.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .or_else(|| uri.strip_prefix("FILE://"))?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    // A query or fragment isn't part of the path.
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = bytes.get(i + 1..i + 3)
            && let Ok(s) = std::str::from_utf8(hex)
            && let Ok(b) = u8::from_str_radix(s, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_special_bytes() {
        assert_eq!(
            path_to_uri(Path::new("/a b/c#d/é.rs")),
            "file:///a%20b/c%23d/%C3%A9.rs"
        );
    }

    #[test]
    fn round_trips() {
        for p in ["/x/y.rs", "/a b/%/ü/ok~_-.txt", "/"] {
            assert_eq!(
                uri_to_path(&path_to_uri(Path::new(p))).unwrap(),
                Path::new(p)
            );
        }
    }

    #[test]
    fn decodes_lowercase_hex_and_localhost() {
        assert_eq!(
            uri_to_path("file://localhost/a%c3%a9").unwrap(),
            Path::new("/aé")
        );
    }

    #[test]
    fn rejects_other_schemes_and_hosts() {
        assert_eq!(uri_to_path("https://x/y"), None);
        assert_eq!(uri_to_path("file://server/share"), None);
        assert_eq!(uri_to_path("untitled:1"), None);
    }
}
