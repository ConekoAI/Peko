//! A peko's own picture (ADR-137).
//!
//! The owner picks a file; [`make`] turns it into the picture: a square
//! crop scaled to 256×256 and encoded again, as PNG when that fits in
//! [`MAX_BYTES`], else as JPEG. Encoding again drops metadata and
//! anything else hidden in the file. The picture is named by its hash
//! ([`hash_of`]), and `identity.avatar` holds `img:<hash>`.
//!
//! The peko's computer keeps the one picture of each of its pekos in the
//! peko's shared folder ([`store`], [`load`], [`clear`]); every other
//! copy is checked against the hash. Pictures fetched for pekos on other
//! computers are kept in a [`Cache`].

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader};
use sha2::{Digest, Sha256};

/// A picture is this many pixels on each side.
pub const SIDE: u32 = 256;
/// A picture is at most this many bytes, so it fits in one IPC packet
/// and one sealed frame once base64-encoded.
pub const MAX_BYTES: usize = 40 * 1024;
/// The largest file accepted to make a picture from.
pub const MAX_INPUT_BYTES: usize = 20 * 1024 * 1024;
/// The largest side of an image accepted to make a picture from.
pub const MAX_INPUT_SIDE: u32 = 4096;
/// What an `identity.avatar` naming a picture starts with.
pub const PREFIX: &str = "img:";
/// Characters in a picture's hash: 16 bytes in base32.
pub const HASH_LEN: usize = 26;
pub const PNG: &str = "image/png";
pub const JPEG: &str = "image/jpeg";

/// JPEG qualities tried in turn until the picture fits.
const JPEG_QUALITIES: [u8; 6] = [85, 80, 75, 70, 65, 60];

/// A picture: its bytes, their type, and the hash that names them.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub hash: String,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("content_type", &self.content_type)
            .field("hash", &self.hash)
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl Picture {
    /// The `identity.avatar` value naming this picture.
    #[must_use]
    pub fn avatar(&self) -> String {
        format!("{PREFIX}{}", self.hash)
    }

    /// Bytes received from elsewhere as the picture named `hash`: kept
    /// only when they hash to that name and are a PNG or a JPEG within
    /// the size limit.
    ///
    /// # Errors
    ///
    /// Says which check failed.
    pub fn received(bytes: Vec<u8>, hash: &str) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err(format!(
                "the picture is {} bytes; at most {MAX_BYTES}",
                bytes.len()
            ));
        }
        let content_type = content_type_of(&bytes)
            .ok_or_else(|| "the picture is not a PNG or a JPEG".to_string())?;
        if hash_of(&bytes) != hash {
            return Err("the picture does not match its name".into());
        }
        Ok(Self {
            bytes,
            content_type,
            hash: hash.to_string(),
        })
    }

    fn extension(&self) -> &'static str {
        extension_for(self.content_type)
    }
}

fn extension_for(content_type: &str) -> &'static str {
    if content_type == PNG {
        "png"
    } else {
        "jpg"
    }
}

/// The name of `bytes`: the first 16 bytes of their SHA-256, in
/// lowercase base32 without padding (26 characters).
#[must_use]
pub fn hash_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    base32_lower(&digest[..16])
}

/// RFC 4648 base32, lowercase, unpadded.
fn base32_lower(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Whether `hash` has the form of a picture's name.
#[must_use]
pub fn is_hash(hash: &str) -> bool {
    hash.len() == HASH_LEN
        && hash
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// The picture an `identity.avatar` names, if it names one.
#[must_use]
pub fn hash_in(avatar: &str) -> Option<&str> {
    avatar.strip_prefix(PREFIX).filter(|h| is_hash(h))
}

/// PNG or JPEG, by the bytes' signature.
#[must_use]
pub fn content_type_of(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(PNG)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(JPEG)
    } else {
        None
    }
}

/// Make a picture from a file the owner picked: PNG, JPEG or WebP, at
/// most [`MAX_INPUT_SIDE`] on each side. Turned as its EXIF says,
/// cropped to the middle square, scaled to [`SIDE`], and encoded again:
/// PNG when that is at most [`MAX_BYTES`], else JPEG (on white, where the
/// image was transparent) at the best quality that fits.
///
/// CPU-heavy for a large image: call it off the async runtime.
///
/// # Errors
///
/// The file is too large, not one of those formats, too large an image,
/// can't be decoded, or makes no picture small enough.
pub fn make(input: &[u8]) -> Result<Picture, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "the file is {} MB; use one of at most {} MB",
            input.len() / (1024 * 1024),
            MAX_INPUT_BYTES / (1024 * 1024)
        ));
    }
    let reader = ImageReader::new(Cursor::new(input))
        .with_guessed_format()
        .map_err(|e| format!("could not read the picture: {e}"))?;
    match reader.format() {
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) => {}
        _ => return Err("use a PNG, JPEG or WebP picture".into()),
    }
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("could not read the picture: {e}"))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err("the picture is empty".into());
    }
    if width > MAX_INPUT_SIDE || height > MAX_INPUT_SIDE {
        return Err(format!(
            "the picture is {width}×{height}; use one at most {MAX_INPUT_SIDE}×{MAX_INPUT_SIDE}"
        ));
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("could not read the picture: {e}"))?;
    decoded.apply_orientation(orientation);

    let (w, h) = (decoded.width(), decoded.height());
    let side = w.min(h);
    let square = decoded.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let rgba = square
        .resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    encode(&rgba)
}

/// Encode a [`SIDE`]×[`SIDE`] image as the picture.
fn encode(rgba: &image::RgbaImage) -> Result<Picture, String> {
    let transparent = rgba.pixels().any(|p| p[3] < 255);
    let png = if transparent {
        encode_png(rgba.as_raw(), image::ExtendedColorType::Rgba8)?
    } else {
        let rgb = DynamicImage::ImageRgba8(rgba.clone()).to_rgb8();
        encode_png(rgb.as_raw(), image::ExtendedColorType::Rgb8)?
    };
    if png.len() <= MAX_BYTES {
        return Ok(Picture {
            hash: hash_of(&png),
            bytes: png,
            content_type: PNG,
        });
    }
    let rgb = on_white(rgba);
    for quality in JPEG_QUALITIES {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
            .write_image(rgb.as_raw(), SIDE, SIDE, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("could not encode the picture: {e}"))?;
        if out.len() <= MAX_BYTES {
            return Ok(Picture {
                hash: hash_of(&out),
                bytes: out,
                content_type: JPEG,
            });
        }
    }
    Err("the picture has too much detail to fit; try a simpler one".into())
}

fn encode_png(raw: &[u8], color: image::ExtendedColorType) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Best,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(raw, SIDE, SIDE, color)
    .map_err(|e| format!("could not encode the picture: {e}"))?;
    Ok(out)
}

/// `rgba` composited onto white.
fn on_white(rgba: &image::RgbaImage) -> image::RgbImage {
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let p = rgba.get_pixel(x, y);
        let a = u16::from(p[3]);
        let mix = |c: u8| ((u16::from(c) * a + 255 * (255 - a) + 127) / 255) as u8;
        image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])])
    })
}

/// Picture requests answered per asking computer per minute (D5).
pub const PEER_ASKS_PER_MINUTE: u32 = 60;

/// Whether another computer may be answered one more picture request
/// this minute.
#[must_use]
pub fn peer_may_ask(runtime: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static ASKS: OnceLock<Mutex<HashMap<String, (Instant, u32)>>> = OnceLock::new();
    let mut asks = ASKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Instant::now();
    asks.retain(|_, (since, _)| now.duration_since(*since) < Duration::from_secs(60));
    let entry = asks.entry(runtime.to_string()).or_insert((now, 0));
    entry.1 += 1;
    entry.1 <= PEER_ASKS_PER_MINUTE
}

// ─── Where a peko's picture is kept ────────────────────────────────────

/// The folder holding a peko's picture, under its shared root.
#[must_use]
pub fn dir(shared_root: &Path) -> PathBuf {
    shared_root.join("avatar")
}

/// Keep `picture` as the peko's one picture, replacing any other.
///
/// # Errors
///
/// The folder or file can't be written.
pub fn store(shared_root: &Path, picture: &Picture) -> std::io::Result<()> {
    let dir = dir(shared_root);
    std::fs::create_dir_all(&dir)?;
    let name = format!("{}.{}", picture.hash, picture.extension());
    write_atomically(&dir.join(&name), &picture.bytes)?;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        if entry.file_name().to_string_lossy() != name {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// The peko's picture named `hash`, if it has that one.
#[must_use]
pub fn load(shared_root: &Path, hash: &str) -> Option<Picture> {
    read_named(&dir(shared_root), hash)
}

/// Remove the peko's picture.
///
/// # Errors
///
/// The folder exists and can't be removed.
pub fn clear(shared_root: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir(shared_root)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// `<hash>.png` or `<hash>.jpg` in `dir`, checked against its name.
fn read_named(dir: &Path, hash: &str) -> Option<Picture> {
    if !is_hash(hash) {
        return None;
    }
    ["png", "jpg"].iter().find_map(|ext| {
        let bytes = std::fs::read(dir.join(format!("{hash}.{ext}"))).ok()?;
        Picture::received(bytes, hash).ok()
    })
}

fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

// ─── Pictures of pekos elsewhere ───────────────────────────────────────

/// Pictures fetched for pekos on other computers, kept by hash. When
/// they take more than the limit, the least recently used go first.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
    max_bytes: u64,
}

impl Cache {
    /// The cache under the daemon's cache directory, at most 50 MB.
    #[must_use]
    pub fn new(cache_root: &Path) -> Self {
        Self::with_limit(cache_root.join("avatars"), 50 * 1024 * 1024)
    }

    #[must_use]
    pub fn with_limit(dir: PathBuf, max_bytes: u64) -> Self {
        Self { dir, max_bytes }
    }

    /// The cached picture named `hash`, marked as just used.
    #[must_use]
    pub fn get(&self, hash: &str) -> Option<Picture> {
        let picture = read_named(&self.dir, hash)?;
        let path = self.dir.join(format!("{hash}.{}", picture.extension()));
        if let Ok(file) = std::fs::File::options().write(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(picture)
    }

    /// Keep `picture`, then make room.
    ///
    /// # Errors
    ///
    /// The cache folder or file can't be written.
    pub fn put(&self, picture: &Picture) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let name = format!("{}.{}", picture.hash, picture.extension());
        write_atomically(&self.dir.join(name), &picture.bytes)?;
        self.evict();
        Ok(())
    }

    fn evict(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                meta.is_file().then(|| {
                    (
                        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        meta.len(),
                        e.path(),
                    )
                })
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= self.max_bytes {
            return;
        }
        files.sort_by_key(|f| f.0);
        for (_, len, path) in files {
            if total <= self.max_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_of(img: &DynamicImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn gradient(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        }))
    }

    /// Pseudo-random pixels: too much detail for a small PNG.
    fn noise(w: u32, h: u32) -> DynamicImage {
        let mut state: u32 = 0x1234_5678;
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |_, _| {
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state & 0xFF) as u8
            };
            image::Rgb([next(), next(), next()])
        }))
    }

    fn png_chunks(bytes: &[u8]) -> Vec<String> {
        let mut chunks = Vec::new();
        let mut at = 8;
        while at + 8 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            chunks.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
            at += 12 + len;
        }
        chunks
    }

    fn jpeg_markers(bytes: &[u8]) -> Vec<u8> {
        let mut markers = Vec::new();
        let mut at = 2;
        while at + 4 <= bytes.len() && bytes[at] == 0xFF {
            let marker = bytes[at + 1];
            markers.push(marker);
            if marker == 0xDA {
                break;
            }
            let len = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
            at += 2 + len;
        }
        markers
    }

    #[test]
    fn base32_matches_rfc_4648() {
        assert_eq!(base32_lower(b"foobar"), "mzxw6ytboi");
        assert_eq!(base32_lower(b"f"), "my");
        assert_eq!(hash_of(b"anything").len(), HASH_LEN);
        assert!(is_hash(&hash_of(b"anything")));
    }

    #[test]
    fn names_are_recognized_only_in_their_form() {
        let hash = hash_of(b"x");
        assert_eq!(hash_in(&format!("img:{hash}")), Some(hash.as_str()));
        assert_eq!(hash_in("img:short"), None);
        assert_eq!(hash_in(&format!("img:{}", hash.to_uppercase())), None);
        assert_eq!(hash_in("garden:aloe"), None);
        assert!(format!("img:{hash}").len() <= crate::principal::config::AVATAR_MAX_BYTES);
    }

    #[test]
    fn a_picture_is_a_256_square_png_with_nothing_else_in_it() {
        let picture = make(&png_of(&gradient(600, 400))).unwrap();
        assert_eq!(picture.content_type, PNG);
        assert!(picture.bytes.len() <= MAX_BYTES);
        assert_eq!(picture.hash, hash_of(&picture.bytes));
        let back = image::load_from_memory(&picture.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (SIDE, SIDE));
        for chunk in png_chunks(&picture.bytes) {
            assert!(
                ["IHDR", "PLTE", "tRNS", "IDAT", "IEND"].contains(&chunk.as_str()),
                "unexpected chunk {chunk}"
            );
        }
    }

    #[test]
    fn a_detailed_picture_becomes_a_jpeg_without_exif() {
        let picture = make(&png_of(&noise(512, 512))).unwrap();
        assert_eq!(picture.content_type, JPEG);
        assert!(
            picture.bytes.len() <= MAX_BYTES,
            "{} bytes",
            picture.bytes.len()
        );
        for marker in jpeg_markers(&picture.bytes) {
            assert!(!(0xE1..=0xEF).contains(&marker), "APP segment {marker:#x}");
        }
        let back = image::load_from_memory(&picture.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (SIDE, SIDE));
    }

    #[test]
    fn transparency_is_kept_when_it_fits() {
        let img = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(300, 300, |x, _| {
            image::Rgba([10, 120, 90, if x < 150 { 0 } else { 255 }])
        }));
        let picture = make(&png_of(&img)).unwrap();
        assert_eq!(picture.content_type, PNG);
        let back = image::load_from_memory(&picture.bytes).unwrap().to_rgba8();
        assert_eq!(back.get_pixel(0, 0)[3], 0);
    }

    #[test]
    fn what_is_not_a_usable_picture_is_refused() {
        assert!(make(b"hello, not a picture").is_err());
        assert!(make(&png_of(&gradient(5000, 10)))
            .unwrap_err()
            .contains("4096"));
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&[0; 32]);
        assert!(make(&gif).is_err());
    }

    #[test]
    fn received_bytes_must_match_their_name() {
        let picture = make(&png_of(&gradient(256, 256))).unwrap();
        assert!(Picture::received(picture.bytes.clone(), &picture.hash).is_ok());
        assert!(Picture::received(picture.bytes.clone(), &hash_of(b"other")).is_err());
        assert!(Picture::received(b"plain text".to_vec(), &hash_of(b"plain text")).is_err());
    }

    #[test]
    fn a_peko_keeps_one_picture() {
        let root = tempfile::tempdir().unwrap();
        let first = make(&png_of(&gradient(256, 256))).unwrap();
        let second = make(&png_of(&gradient(300, 300))).unwrap();
        store(root.path(), &first).unwrap();
        assert_eq!(load(root.path(), &first.hash), Some(first.clone()));
        store(root.path(), &second).unwrap();
        assert_eq!(load(root.path(), &first.hash), None);
        assert_eq!(load(root.path(), &second.hash), Some(second.clone()));
        assert_eq!(std::fs::read_dir(dir(root.path())).unwrap().count(), 1);
        clear(root.path()).unwrap();
        assert_eq!(load(root.path(), &second.hash), None);
        clear(root.path()).unwrap();
    }

    #[test]
    fn the_cache_drops_the_least_recently_used() {
        let root = tempfile::tempdir().unwrap();
        let a = make(&png_of(&gradient(256, 256))).unwrap();
        let b = make(&png_of(&gradient(260, 260))).unwrap();
        let limit = (a.bytes.len() + b.bytes.len() - 1) as u64;
        let cache = Cache::with_limit(root.path().join("avatars"), limit);
        cache.put(&a).unwrap();
        // Older than anything written next.
        let a_path = root.path().join("avatars").join(format!("{}.png", a.hash));
        std::fs::File::options()
            .write(true)
            .open(&a_path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        cache.put(&b).unwrap();
        assert_eq!(cache.get(&a.hash), None);
        assert_eq!(cache.get(&b.hash), Some(b));
    }
}
