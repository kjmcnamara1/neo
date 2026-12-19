//! Kitty graphics protocol (Plan 14, item 7.5): the server-side image
//! store and per-window placements, plus the APC sequences the client
//! emits. Images are uploaded once per client (PNG bytes) and then
//! placed at a cell rectangle; the client diffs placements between
//! frames, so an unchanged placement is never re-sent.
//!
//! Only PNG is transmitted (`f=100`); other formats are converted
//! with ImageMagick when available (`magick <path> png:-`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::core::ids::{BufferId, PaneId, WindowId};
use crate::core::session::Session;

/// Largest image sent to a terminal (the wire frame cap is 16 MiB and
/// base64 inflates by a third).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Unplaced uploads are forgotten after this long.
const STORE_TTL: Duration = Duration::from_secs(60);
const CONVERT_TIMEOUT: Duration = Duration::from_secs(2);
/// Longest side (px) an image is shrunk to before upload.
const MAX_SIDE: u32 = 1200;
/// Kitty wants transmission chunks of at most 4096 base64 chars.
const CHUNK: usize = 4096;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Asked at client startup; a reply (`ESC _ G i=31;OK ESC \`) means the
/// terminal (or the multiplexer in front of it) speaks the protocol.
/// shortcut: no unicode-placeholder fallback for terminals that only
/// answer through a multiplexer, upgrade if tuios forwards APC.
pub const QUERY_SEQUENCE: &str = "\x1b_Gi=31,s=1,v=1,a=q,t=d;AAAA\x1b\\";
pub const DELETE_ALL_SEQUENCE: &str = "\x1b_Ga=d,d=a,q=2\x1b\\";

/// One uploaded image (`f=100`, PNG).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageUpload {
    pub id: u32,
    pub data: Vec<u8>,
}

/// An image placed in the `cols`x`rows` cell box at (`x`, `y`); the
/// client fits it inside, keeping its aspect (`fit`), so it needs the
/// image's pixel size `px`. `z` is the stacking order (previews use 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePlacement {
    pub id: u32,
    pub x: u16,
    pub y: u16,
    pub cols: u16,
    pub rows: u16,
    pub z: i32,
    pub px: (u32, u32),
}

/// A PNG's pixel size from its IHDR chunk.
pub fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    let dim = |at: usize| {
        data.get(at..at + 4)
            .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
    };
    data.starts_with(&PNG_MAGIC)
        .then(|| dim(16).zip(dim(20)))
        .flatten()
}

/// `p` shrunk to the cells its image covers at its aspect ratio, centred
/// in its box. `cell` is a cell's pixel size (`None`: assume 1:2, which
/// also lets an image grow to fill the box); with it, images never grow
/// past their own size.
pub fn fit(p: &ImagePlacement, cell: Option<(u32, u32)>) -> ImagePlacement {
    let (iw, ih) = (f64::from(p.px.0.max(1)), f64::from(p.px.1.max(1)));
    let (cw, ch) = cell.map_or((1.0, 2.0), |(w, h)| {
        (f64::from(w.max(1)), f64::from(h.max(1)))
    });
    let (bw, bh) = (f64::from(p.cols) * cw, f64::from(p.rows) * ch);
    let mut scale = (bw / iw).min(bh / ih);
    if cell.is_some() {
        scale = scale.min(1.0);
    }
    let cols = ((iw * scale / cw).round() as u16).clamp(1, p.cols.max(1));
    let rows = ((ih * scale / ch).round() as u16).clamp(1, p.rows.max(1));
    ImagePlacement {
        x: p.x.saturating_add(p.cols.saturating_sub(cols) / 2),
        y: p.y.saturating_add(p.rows.saturating_sub(rows) / 2),
        cols,
        rows,
        ..*p
    }
}

/// Transmission APC for `up`, chunked at 4096 base64 chars. `a=t`
/// only stores it (`a=T` would also display it at the cursor), and every
/// command carries `q=2`: replies would reach the client as keystrokes.
pub fn transmit_sequence(up: &ImageUpload) -> String {
    let b64 = crate::clipboard::encode_base64(&up.data);
    // An empty upload still gets one (empty) chunk; the store rejects
    // empty data, but keep the sequence well-formed regardless.
    let mut chunks = b64.as_bytes().chunks(CHUNK).peekable();
    if chunks.peek().is_none() {
        return format!("\x1b_Ga=t,f=100,i={},t=d,q=2,m=0;\x1b\\", up.id);
    }
    let mut out = String::new();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = if chunks.peek().is_some() { 1 } else { 0 };
        let text = std::str::from_utf8(chunk).expect("base64 is ASCII");
        if first {
            out.push_str(&format!(
                "\x1b_Ga=t,f=100,i={},t=d,q=2,m={more};{text}\x1b\\",
                up.id
            ));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gq=2,m={more};{text}\x1b\\"));
        }
    }
    out
}

/// Placement APC for `p`; the caller moves the cursor to (`p.x`, `p.y`)
/// first. `p=1` is the placement id: re-placing an image id replaces
/// its previous placement (after the matching delete).
pub fn place_sequence(p: &ImagePlacement) -> String {
    format!(
        "\x1b_Ga=p,i={},p=1,c={},r={},z={},C=1,q=2\x1b\\",
        p.id, p.cols, p.rows, p.z
    )
}

/// Deletes image `id` and all its placements. Placement-scoped delete
/// (`d=p`) proved unreliable in WezTerm (stale copies accumulate), so
/// re-placing an image always goes through delete-by-image + transmit.
pub fn delete_image_sequence(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// Whether `path` looks like an image previews can show.
pub fn is_image_path(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let ext = ext.to_ascii_lowercase();
            matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "avif"
            )
        }
        None => false,
    }
}

/// PNG bytes for `path`: the file itself when it already is PNG, else
/// ImageMagick's conversion (bounded, `magick` then `convert`).
pub fn file_to_png(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{}: image too large ({} bytes, max {MAX_IMAGE_BYTES})",
            path.display(),
            data.len()
        ));
    }
    // A PNG within the bound goes as is.
    let is_png = data.starts_with(&PNG_MAGIC);
    if png_size(&data).is_some_and(|(w, h)| w.max(h) <= MAX_SIDE) {
        return Ok(data);
    }
    for prog in ["magick", "convert"] {
        if let Some(png) = convert(prog, path) {
            return Ok(png);
        }
    }
    if is_png {
        return Ok(data);
    }
    Err(format!(
        "{}: not a PNG and no ImageMagick (magick/convert) to convert it",
        path.display()
    ))
}

fn convert(prog: &str, path: &Path) -> Option<Vec<u8>> {
    // First frame, EXIF-rotated, shrunk to MAX_SIDE, fast zlib (`-quality
    // 10`): a full-size photo re-encoded as PNG takes seconds and megabytes.
    let mut src = path.as_os_str().to_owned();
    src.push("[0]");
    let mut child = Command::new(prog)
        .arg(src)
        .args(["-auto-orient", "-thumbnail"])
        .arg(format!("{MAX_SIDE}x{MAX_SIDE}>"))
        .args(["-quality", "10", "png:-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout
            .by_ref()
            .take(MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + CONVERT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let buf = rx.recv_timeout(Duration::from_millis(100)).ok()?;
                return buf.starts_with(&PNG_MAGIC).then_some(buf);
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => return None,
        }
    }
}

/// A file to convert off the server thread; `key` is its (mtime, size)
/// when queued, so the result is cached under what was read.
#[derive(Clone, Debug)]
pub struct ImageLoad {
    pub path: PathBuf,
    pub key: (u128, u64),
}

impl ImageLoad {
    pub fn run(&self) -> Result<Vec<u8>, String> {
        file_to_png(&self.path)
    }
}

fn image_key(path: &Path) -> Result<(u128, u64), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mtime: u128 = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok((mtime, meta.len()))
}

impl Session {
    fn image_store_put(&mut self, data: Vec<u8>) -> u32 {
        let id = self.next_image_id;
        self.next_image_id += 1;
        self.image_store
            .insert(id, (Arc::new(data), Instant::now()));
        id
    }

    /// Registers raw PNG bytes for placement; returns the image id.
    pub(crate) fn image_upload(&mut self, data: Vec<u8>) -> Result<u32, String> {
        if data.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "image too large ({} bytes, max {MAX_IMAGE_BYTES})",
                data.len()
            ));
        }
        if !data.starts_with(&PNG_MAGIC) {
            return Err("image data is not PNG (convert it first, e.g. with ImageMagick)".into());
        }
        Ok(self.image_store_put(data))
    }

    /// The stored image for `path` if it is cached at `key`.
    fn image_cached(&mut self, path: &Path, key: (u128, u64)) -> Option<u32> {
        let &(mtime, len, id) = self.image_paths.get(path)?;
        let (_, at) = self
            .image_store
            .get_mut(&id)
            .filter(|_| (mtime, len) == key)?;
        *at = Instant::now();
        Some(id)
    }

    fn image_store_path(&mut self, path: &Path, key: (u128, u64), png: Vec<u8>) -> u32 {
        let id = self.image_store_put(png);
        self.image_paths
            .insert(path.to_path_buf(), (key.0, key.1, id));
        id
    }

    /// Loads `path` (converting to PNG when needed, cached by path,
    /// size and mtime) and returns its image id. Blocks on the
    /// conversion; previews use `show_image_in_pane`, which doesn't.
    pub(crate) fn image_load(&mut self, path: &Path) -> Result<u32, String> {
        let key = image_key(path)?;
        if let Some(id) = self.image_cached(path, key) {
            return Ok(id);
        }
        let png = file_to_png(path)?;
        Ok(self.image_store_path(path, key, png))
    }

    pub fn take_image_loads(&mut self) -> Vec<ImageLoad> {
        std::mem::take(&mut self.image_loads)
    }

    /// A queued conversion ended: cache it, then place it over every
    /// pane still waiting for it (or show the error there).
    pub fn image_loaded(&mut self, load: ImageLoad, result: Result<Vec<u8>, String>) {
        self.image_loading.remove(&load.path);
        let id = result.map(|png| self.image_store_path(&load.path, load.key, png));
        let waiting: Vec<(WindowId, PaneId)> = self
            .windows_iter()
            .flat_map(|win| {
                win.image_wanted
                    .iter()
                    .filter(|(_, p)| **p == load.path)
                    .map(move |(&pane, _)| (win.id, pane))
            })
            .collect();
        for (w, pane) in waiting {
            if let Some(win) = self.window_mut(w) {
                win.image_wanted.remove(&pane);
            }
            let shown = match &id {
                Ok(_) => self.show_image_in_pane(w, pane, &load.path).map(|_| ()),
                Err(e) => Err(e.clone()),
            };
            if let Err(e) = shown
                && let Some(b) = self.pane(pane).map(|p| p.buffer)
                && let Some(buf) = self.buffer_mut(b)
            {
                let text = format!("{}\n{e}", buf.text);
                buf.set_text_untracked(&text);
            }
        }
    }

    pub(crate) fn image_data(&self, id: u32) -> Option<Arc<Vec<u8>>> {
        self.image_store.get(&id).map(|(d, _)| Arc::clone(d))
    }

    /// Cached PNG pixel dimensions `(width, height)` for an uploaded image.
    pub(crate) fn image_px(&self, id: u32) -> Option<(u32, u32)> {
        self.image_store.get(&id).and_then(|(d, _)| png_size(d))
    }

    /// Places image `id` in window `w`, replacing its previous placement.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn image_place(
        &mut self,
        w: WindowId,
        id: u32,
        x: u16,
        y: u16,
        cols: u16,
        rows: u16,
        z: i32,
    ) -> Result<(), String> {
        let px = self
            .image_store
            .get(&id)
            .and_then(|(d, _)| png_size(d))
            .ok_or_else(|| format!("no image {id}"))?;
        let win = self.window_mut(w).ok_or("window closed")?;
        if !win.graphics {
            return Err("the terminal has no Kitty graphics support".into());
        }
        // Kept within the window, so later arithmetic never overflows.
        let x = x.min(win.width.saturating_sub(1));
        let y = y.min(win.height.saturating_sub(1));
        let placement = ImagePlacement {
            id,
            x,
            y,
            cols: cols.clamp(1, win.width.saturating_sub(x).max(1)),
            rows: rows.clamp(1, win.height.saturating_sub(y).max(1)),
            z,
            px,
        };
        win.images.retain(|p| p.id != id);
        win.images.push(placement);
        Ok(())
    }

    /// Removes the placement of `id` in `w` (all of them when `None`),
    /// covering both explicit `win.images` and pane-bound `win.image_previews`.
    pub(crate) fn image_clear(&mut self, w: WindowId, id: Option<u32>) {
        if let Some(win) = self.window_mut(w) {
            match id {
                Some(id) => {
                    win.images.retain(|p| p.id != id);
                    win.image_previews.retain(|_, v| *v != id);
                }
                None => {
                    win.images.clear();
                    win.image_previews.clear();
                }
            }
        }
    }

    pub(crate) fn set_window_graphics(&mut self, w: WindowId, on: bool) {
        if let Some(win) = self.window_mut(w) {
            win.graphics = on;
        }
    }

    pub(crate) fn set_window_scroll_caps(
        &mut self,
        w: WindowId,
        scroll_margins: bool,
        nested_mux: bool,
    ) {
        if let Some(win) = self.window_mut(w) {
            win.scroll_margins = scroll_margins;
            win.nested_mux = nested_mux;
        }
    }

    /// Places `path` over `pane`'s text rect, remembering it as the
    /// pane's preview image. An image not converted yet is queued for
    /// the server's threads and placed when it arrives (`Ok(None)`
    /// meanwhile), so moving through images never waits on ImageMagick.
    /// Errors when the window's terminal cannot show images.
    pub(crate) fn show_image_in_pane(
        &mut self,
        w: WindowId,
        pane: PaneId,
        path: &Path,
    ) -> Result<Option<u32>, String> {
        let win = self.window(w).ok_or("window closed")?;
        if !win.graphics {
            return Err("the terminal has no Kitty graphics support".into());
        }
        let rect = self
            .text_rect(w, pane)
            .filter(|r| r.width > 0 && r.height > 0)
            .ok_or("pane is not visible")?;
        let _ = rect;
        self.clear_image_preview(w, pane);
        let key = image_key(path)?;
        let Some(id) = self.image_cached(path, key) else {
            if self.image_loading.insert(path.to_path_buf()) {
                let path = path.to_path_buf();
                self.image_loads.push(ImageLoad { path, key });
            }
            if let Some(win) = self.window_mut(w) {
                win.image_wanted.insert(pane, path.to_path_buf());
            }
            return Ok(None);
        };
        if let Some(win) = self.window_mut(w) {
            win.image_previews.insert(pane, id);
        }
        Ok(Some(id))
    }

    /// Drops `pane`'s preview image binding (if any) from window `w`.
    pub(crate) fn clear_image_preview(&mut self, w: WindowId, pane: PaneId) {
        if let Some(win) = self.window_mut(w) {
            win.image_wanted.remove(&pane);
            win.image_previews.remove(&pane);
        }
    }

    /// A read-only scratch buffer holding `text` (an image placeholder).
    pub(crate) fn image_placeholder(&mut self, text: &str) -> BufferId {
        let b = self.create_scratch(None, true);
        self.buffer_mut(b)
            .expect("just made")
            .set_text_untracked(text);
        b
    }

    /// Forgets preview images of panes that no longer exist and uploads
    /// nothing placed and older than the TTL. Run before rendering.
    pub(crate) fn prune_images(&mut self) {
        let mut placed: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let ws: Vec<WindowId> = self.windows_iter().map(|w| w.id).collect();
        for w in ws {
            let panes = self.window(w).map(|x| x.layout.panes()).unwrap_or_default();
            let dead: Vec<PaneId> = self.window(w).map_or_else(Vec::new, |win| {
                win.image_previews
                    .keys()
                    .chain(win.image_wanted.keys())
                    .filter(|p| !panes.contains(p))
                    .copied()
                    .collect()
            });
            for p in dead {
                self.clear_image_preview(w, p);
            }
            if let Some(win) = self.window(w) {
                placed.extend(win.images.iter().map(|p| p.id));
                placed.extend(win.image_previews.values().copied());
            }
        }
        let now = Instant::now();
        self.image_store
            .retain(|id, (_, at)| placed.contains(id) || now.duration_since(*at) < STORE_TTL);
        let store = &self.image_store;
        self.image_paths
            .retain(|_, (_, _, id)| store.contains_key(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::tests::fx;
    use crate::core::session::SpaceRequest;

    const PNG_1X1: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\
        \x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\nIDATx\x9cc\x00\x01\x00\x00\x05\x00\x01\
        \r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82";

    #[test]
    fn transmit_chunks_and_place_sequences() {
        let small = ImageUpload {
            id: 7,
            data: b"abc".to_vec(),
        };
        assert_eq!(
            transmit_sequence(&small),
            "\x1b_Ga=t,f=100,i=7,t=d,q=2,m=0;YWJj\x1b\\"
        );
        // 4000 zero bytes -> 5336 base64 chars -> two chunks (4096 + rest).
        let big = ImageUpload {
            id: 8,
            data: vec![0u8; 4000],
        };
        let seq = transmit_sequence(&big);
        assert_eq!(seq.matches("\x1b_G").count(), 2, "{seq:?}");
        assert!(
            seq.contains("i=8,t=d,q=2,m=1;") && seq.contains("\x1b_Gq=2,m=0;"),
            "{seq:?}"
        );
        let p = ImagePlacement {
            id: 7,
            x: 1,
            y: 2,
            cols: 3,
            rows: 4,
            z: -1,
            px: (30, 80),
        };
        assert_eq!(
            place_sequence(&p),
            "\x1b_Ga=p,i=7,p=1,c=3,r=4,z=-1,C=1,q=2\x1b\\"
        );
        assert_eq!(delete_image_sequence(7), "\x1b_Ga=d,d=I,i=7,q=2\x1b\\");
        // Fitting keeps the aspect: a square image in a 40x10 box of
        // 10x20 px cells is 20x10 cells, centred; never grown past its size.
        let sq = |px| ImagePlacement {
            x: 0,
            y: 0,
            cols: 40,
            rows: 10,
            px,
            ..p
        };
        let f = fit(&sq((1000, 1000)), Some((10, 20)));
        assert_eq!((f.x, f.y, f.cols, f.rows), (10, 0, 20, 10));
        let f = fit(&sq((100, 100)), Some((10, 20)));
        assert_eq!((f.x, f.y, f.cols, f.rows), (15, 2, 10, 5));
        // Unknown cell size: 1:2 cells, fills the box.
        let f = fit(&sq((100, 100)), None);
        assert_eq!((f.cols, f.rows), (20, 10));
        // A huge box near the u16 limit does not overflow.
        let huge = ImagePlacement {
            x: 60000,
            y: 60000,
            cols: 60000,
            rows: 60000,
            px: (1, 1000),
            ..p
        };
        let f = fit(&huge, None);
        assert_eq!((f.x, f.cols), (u16::MAX, 120));
        let f = fit(
            &ImagePlacement {
                px: (1000, 1),
                ..huge
            },
            None,
        );
        assert_eq!((f.y, f.rows), (u16::MAX, 30));
        assert_eq!(png_size(PNG_1X1), Some((1, 1)));
    }

    #[test]
    fn upload_validates_png_and_place_replaces() {
        let mut f = fx(80, 24);
        assert!(f.s.image_upload(b"not png".to_vec()).is_err());
        let id = f.s.image_upload(PNG_1X1.to_vec()).unwrap();
        // No graphics on this window yet.
        assert!(f.s.image_place(f.w, id, 0, 0, 10, 5, 0).is_err());
        f.s.set_window_graphics(f.w, true);
        f.s.image_place(f.w, id, 0, 0, 10, 5, 0).unwrap();
        f.s.image_place(f.w, id, 2, 3, 4, 4, 0).unwrap();
        let win = f.win();
        assert_eq!(win.images.len(), 1);
        assert_eq!((win.images[0].x, win.images[0].y), (2, 3));
        // Kept within the window.
        f.s.image_place(f.w, id, 60000, 60000, 60000, 60000, 0)
            .unwrap();
        let i = f.win().images[0];
        assert_eq!((i.x, i.y, i.cols, i.rows), (79, 23, 1, 1));
        f.s.image_place(f.w, id, 70, 20, 60000, 60000, 0).unwrap();
        let i = f.win().images[0];
        assert_eq!((i.x, i.y, i.cols, i.rows), (70, 20, 10, 4));
        f.s.image_clear(f.w, Some(id));
        assert!(f.win().images.is_empty());
        let _ = SpaceRequest::Auto;
    }

    #[test]
    fn image_paths_and_load() {
        assert!(is_image_path(Path::new("a/PHOTO.JPG")));
        assert!(is_image_path(Path::new("x.png")));
        assert!(!is_image_path(Path::new("x.txt")));
        let mut f = fx(80, 24);
        let path = f._tmp.path().join("tiny.png");
        std::fs::write(&path, PNG_1X1).unwrap();
        let id = f.s.image_load(&path).unwrap();
        assert_eq!(f.s.image_load(&path).unwrap(), id, "cached by path+mtime");
        assert_eq!(f.s.image_data(id).unwrap().as_ref(), PNG_1X1);
        let txt = f._tmp.path().join("notes.txt");
        std::fs::write(&txt, b"hello").unwrap();
        assert!(f.s.image_load(&txt).is_err());
    }

    #[test]
    fn conversion_shrinks_to_max_side() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = dir.path().join("wide.jpg");
        let made = Command::new("magick")
            .args(["-size", "2000x10", "xc:red"])
            .arg(&jpg)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("note: no ImageMagick, skipping");
            return;
        }
        let png = file_to_png(&jpg).unwrap();
        assert!(png.starts_with(&PNG_MAGIC));
        assert_eq!(
            u32::from_be_bytes(png[16..20].try_into().unwrap()),
            MAX_SIDE
        );
    }

    #[test]
    fn prune_drops_stale_unplaced_uploads() {
        let mut f = fx(80, 24);
        let id = f.s.image_upload(PNG_1X1.to_vec()).unwrap();
        f.s.image_store.get_mut(&id).unwrap().1 = Instant::now() - Duration::from_secs(3600);
        f.s.prune_images();
        assert!(f.s.image_data(id).is_none());
        let id2 = f.s.image_upload(PNG_1X1.to_vec()).unwrap();
        f.s.set_window_graphics(f.w, true);
        f.s.image_place(f.w, id2, 0, 0, 1, 1, 0).unwrap();
        f.s.image_store.get_mut(&id2).unwrap().1 = Instant::now() - Duration::from_secs(3600);
        f.s.prune_images();
        assert!(f.s.image_data(id2).is_some(), "placed uploads stay");
    }
}
