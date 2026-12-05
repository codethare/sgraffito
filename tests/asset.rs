use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sgraffito::asset::{self, MAX_ASSET_BYTES};
use sgraffito::canvas::Doc;
use tiny_skia::{Color, Pixmap};

fn scratch(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sgraffito-asset-{}-{stamp}-{tag}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn png(width: u32, height: u32, color: Color) -> Vec<u8> {
    let mut pixmap = Pixmap::new(width, height).unwrap();
    pixmap.fill(color);
    pixmap.encode_png().unwrap()
}

fn is_digest(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sha256_matches_the_nist_vectors() {
    assert_eq!(
        asset::sha256(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        asset::sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        asset::sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn import_stores_a_named_file_once() {
    let dir = scratch("import");
    let bytes = png(20, 10, Color::from_rgba8(255, 80, 0, 255));

    let first = asset::import(&dir, &bytes).unwrap();
    assert!(
        is_digest(&first.name),
        "name is not a digest: {}",
        first.name
    );
    assert_eq!((first.width, first.height), (20, 10));
    let file = asset::path(&dir, &first.name);
    assert!(std::fs::metadata(&file).unwrap().len() > 0);

    let second = asset::import(&dir, &bytes).unwrap();
    assert_eq!(first, second);
    let files = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(files, 1, "the same bytes must reuse one asset file");

    let loaded = asset::load(&dir, &first.name).unwrap();
    assert_eq!((loaded.width(), loaded.height()), (20, 10));
    cleanup(&dir);
}

#[test]
fn import_rejects_non_png_bytes() {
    let dir = scratch("unsupported");
    let error = asset::import(&dir, b"not a png").unwrap_err();
    assert!(error.contains("unsupported image"), "{error}");
    cleanup(&dir);
}

#[test]
fn import_rejects_files_over_the_byte_limit() {
    let dir = scratch("huge");
    let bytes = vec![0u8; MAX_ASSET_BYTES + 1];
    let error = asset::import(&dir, &bytes).unwrap_err();
    assert!(error.contains("too large"), "{error}");
    cleanup(&dir);
}

#[test]
fn import_downscales_a_long_side() {
    let dir = scratch("downscale");
    let imported = asset::import(&dir, &png(5000, 10, Color::from_rgba8(0, 200, 0, 255))).unwrap();
    assert_eq!((imported.width, imported.height), (4096, 8));
    cleanup(&dir);
}

#[test]
fn import_rejects_images_over_the_pixel_limit() {
    let dir = scratch("pixels");
    let error =
        asset::import(&dir, &png(4100, 4100, Color::from_rgba8(0, 0, 255, 255))).unwrap_err();
    assert!(error.contains("too many pixels"), "{error}");
    cleanup(&dir);
}

#[test]
fn load_of_a_missing_asset_is_none() {
    let dir = scratch("missing");
    assert!(asset::load(&dir, &"0".repeat(64)).is_none());
    cleanup(&dir);
}

#[test]
fn sweep_removes_only_unreferenced_assets() {
    let dir = scratch("sweep");
    let keep = asset::import(&dir, &png(8, 8, Color::from_rgba8(255, 0, 0, 255))).unwrap();
    let drop = asset::import(&dir, &png(8, 8, Color::from_rgba8(0, 0, 255, 255))).unwrap();
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, b"not an asset").unwrap();

    let doc: Doc = serde_json::from_value(serde_json::json!({
        "boards": {
            "Board 1": {
                "shapes": [{
                    "kind": "rect",
                    "color": "#ffffff",
                    "width": 2.0,
                    "from": [0.0, 0.0],
                    "to": [8.0, 8.0],
                    "file": keep.name,
                }]
            }
        }
    }))
    .unwrap();

    assert_eq!(asset::sweep(&dir, &doc), 1);
    assert!(asset::path(&dir, &keep.name).exists());
    assert!(!asset::path(&dir, &drop.name).exists());
    assert!(notes.exists());
    cleanup(&dir);
}
