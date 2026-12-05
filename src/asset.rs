//! The picture bytes a board points at.
//!
//! A board stores only an asset's name, because [`Doc`](crate::canvas::Doc) is cloned whole for every
//! undo step: pixels inside it would be copied again by every stroke drawn afterwards. The bytes live
//! next to the document under `assets/`, one file per distinct picture. The name is the SHA-256 digest
//! of the stored bytes, so `sha256sum assets/<name>.png` verifies a file against the name a board
//! carries, and importing the same picture twice reuses the one file.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

/// The largest PNG import accepted, before decoding. A phone screenshot or a photo fits; a stray
/// multi-gigabyte file is refused before the decoder allocates for it.
pub const MAX_ASSET_BYTES: usize = 4 * 1024 * 1024;

/// The most pixels an imported image may have. A 4096×4096 picture is exactly this limit.
pub const MAX_ASSET_PIXELS: u64 = 16 * 1024 * 1024;

/// The longest side an imported image is downscaled to. 4096 keeps a wallpaper-sized picture sharp
/// while bounding the premultiplied buffer and the time a board takes to draw it.
pub const MAX_ASSET_SIDE: u32 = 4096;

/// What an import produced: the name a board points at, and the size stored under that name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// Where the asset called `name` lives in `dir`.
pub fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.png"))
}

/// Store a PNG read from the clipboard or a file, downscaling it when a side is too long.
///
/// Returns the digest of the bytes actually written, so the caller stores that in the shape and two
/// imports of the same picture agree on one file.
pub fn import(dir: &Path, bytes: &[u8]) -> Result<Imported, String> {
    if bytes.len() > MAX_ASSET_BYTES {
        return Err("image is too large".to_string());
    }
    let pixmap = Pixmap::decode_png(bytes).map_err(|_| "unsupported image".to_string())?;
    let (width, height) = (pixmap.width(), pixmap.height());
    if u64::from(width) * u64::from(height) > MAX_ASSET_PIXELS {
        return Err("image has too many pixels".to_string());
    }
    if width.max(height) > MAX_ASSET_SIDE {
        let scale = f64::from(MAX_ASSET_SIDE) / f64::from(width.max(height));
        let (w, h) = (
            (f64::from(width) * scale).round().max(1.0) as u32,
            (f64::from(height) * scale).round().max(1.0) as u32,
        );
        let mut scaled = Pixmap::new(w, h).ok_or_else(|| "image is too large".to_string())?;
        scaled.draw_pixmap(
            0,
            0,
            pixmap.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..PixmapPaint::default()
            },
            Transform::from_scale(w as f32 / width as f32, h as f32 / height as f32),
            None,
        );
        return store(
            dir,
            scaled
                .encode_png()
                .map_err(|_| "unsupported image".to_string())?,
            w,
            h,
        );
    }
    store(
        dir,
        pixmap
            .encode_png()
            .map_err(|_| "unsupported image".to_string())?,
        width,
        height,
    )
}

fn store(dir: &Path, bytes: Vec<u8>, width: u32, height: u32) -> Result<Imported, String> {
    let name = sha256(&bytes);
    std::fs::create_dir_all(dir).map_err(|_| "could not store the image".to_string())?;
    let target = path(dir, &name);
    if !target.exists() {
        let temp = dir.join(format!("{name}.png.tmp"));
        std::fs::write(&temp, &bytes).map_err(|_| "could not store the image".to_string())?;
        if std::fs::rename(&temp, &target).is_err() {
            let _ = std::fs::remove_file(&temp);
            return Err("could not store the image".to_string());
        }
    }
    Ok(Imported {
        name,
        width,
        height,
    })
}

/// The pixels of an asset, or `None` when its file is missing or is not a PNG this build can read.
/// A board still draws without the picture, so a missing asset is not an error.
pub fn load(dir: &Path, name: &str) -> Option<Pixmap> {
    let bytes = std::fs::read(path(dir, name)).ok()?;
    Pixmap::decode_png(&bytes).ok()
}

/// Delete every PNG in `dir` that no board of `doc` points at, and return how many were removed.
///
/// Only files this module wrote — a 64-character lowercase hex stem with a `png` extension — are
/// candidates; anything else in the directory is left alone. Missing directories are simply empty.
pub fn sweep(dir: &Path, doc: &crate::canvas::Doc) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("png") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !is_digest(stem) {
            continue;
        }
        let referenced = doc.boards.values().any(|board| {
            board
                .shapes
                .iter()
                .any(|shape| shape.file.as_deref() == Some(stem))
        });
        if !referenced && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn is_digest(stem: &str) -> bool {
    stem.len() == 64
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// SHA-256, lowercase hex. Implemented here because the one hash this module needs is not worth a
/// dependency, and the name of an asset is read back by `sha256sum` and by nothing else.
pub fn sha256(bytes: &[u8]) -> String {
    let mut state = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let (blocks, tail) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let mut padding = [0u8; 128];
    padding[..tail.len()].copy_from_slice(tail);
    padding[tail.len()] = 0x80;
    let end = if tail.len() < 56 { 64 } else { 128 };
    padding[end - 8..end].copy_from_slice(&((bytes.len() as u64) * 8).to_be_bytes());
    compress(&mut state, &padding[..64]);
    if end == 128 {
        compress(&mut state, &padding[64..]);
    }
    let mut hex = String::with_capacity(64);
    for word in state {
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

fn compress(state: &mut [u32; 8], block: &[u8]) {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut w = [0u32; 64];
    for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
        w[i] = u32::from_be_bytes(*chunk);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *slot = slot.wrapping_add(value);
    }
}
