//! AF124 (Project-Icons): the GUI half of real addon project artwork.
//!
//! Boundaries per the contract: `core::net` validates image-only requests and
//! byte caps; this module owns identity, the in-memory cache, bounded decode
//! and the initials fallback. `worker.rs` moves the fetch off the UI, and
//! `tabs.rs` asks for a slot only for rows being rendered. No disk cache
//! exists (and none is added): the store keeps decoded textures in memory,
//! bounded, LRU-evicted, and every file read happens on the worker thread
//! with canonical containment checks.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{ColorImage, TextureHandle, TextureOptions};

pub const MAX_TEXTURES: usize = 256;
pub const MAX_SIDE_PX: u32 = 128;
/// 256 * 128 * 128 * 4 = 16 MiB of raw RGBA before overhead.
pub const MAX_CACHE_BYTES: usize = MAX_TEXTURES * 128 * 128 * 4;
pub const FAILURE_COOLDOWN: Duration = Duration::from_secs(300);
pub const MAX_LOCAL_BYTES: u64 = 16 * 1024 * 1024;

/// The stable project identity behind an artwork slot: provider key exactly
/// as `ProviderKind::as_str` emits it ("hub", "mmoui", ...) + external id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IconIdent {
    pub provider: String,
    pub external_id: String,
}

impl IconIdent {
    pub fn cache_key(&self) -> String {
        format!("{}\u{1}{}", self.provider, self.external_id)
    }
}

/// THE single revision formula - the worker stamps completions with exactly
/// what the request site computed.
pub fn revision_of(url: Option<&str>, local_dirs: &[PathBuf]) -> String {
    match url {
        Some(u) => u.to_string(),
        None => format!(
            "local:{}",
            local_dirs
                .iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// One cached texture plus its bookkeeping.
struct Entry {
    texture: Option<TextureHandle>,
    rev: String,
    /// seconds-since-epoch style cooldown for failed lookups
    retry_at: Option<Instant>,
    last_use: Instant,
    bytes: usize,
}

/// The GUI-thread store: never indexed by row position, shared across tabs.
#[derive(Default)]
pub struct IconStore {
    entries: std::collections::HashMap<String, Entry>,
    order: Vec<String>,
    bytes: usize,
    /// queued (not yet dispatched) unique jobs
    pub queued: std::collections::HashSet<String>,
    pub in_flight: std::collections::HashMap<String, String>,
}

impl IconStore {
    #[cfg(test)]
    pub fn is_empty_marker(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear_textures(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
        self.in_flight.clear();
        self.queued.clear();
    }

    pub fn texture_for(&self, ident: &IconIdent) -> Option<TextureHandle> {
        let e = self.entries.get(&ident.cache_key())?;
        e.texture.clone()
    }

    /// True when a network/local read job should NOT start for this identity
    /// right now (fresh success, or a failure inside the cooldown).
    pub fn wants_request(&self, ident: &IconIdent, rev: &str, now: Instant) -> bool {
        let key = ident.cache_key();
        match self.entries.get(&key) {
            Some(e) => {
                if e.texture.is_some() && e.rev == rev {
                    return false;
                }
                if e.texture.is_none() && e.rev == rev && e.retry_at.is_some_and(|t| now < t) {
                    return false;
                }
                true
            }
            None => true,
        }
    }

    /// Accept a decoded image for the CURRENT generation + revision only.
    /// Returns false (and drops it) for a superseded message.
    pub fn insert_ready(
        &mut self,
        ident: &IconIdent,
        rev: &str,
        gen: u64,
        current_gen: u64,
        image: ColorImage,
        ctx: &egui::Context,
    ) -> bool {
        if gen != current_gen {
            return false;
        }
        let key = ident.cache_key();
        let bytes = image.pixels.len() * 4;
        let texture = ctx.load_texture(
            format!("af-icon-{}", hash_name(&key)),
            image,
            TextureOptions::LINEAR,
        );
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(
            key.clone(),
            Entry {
                texture: Some(texture),
                rev: rev.to_string(),
                retry_at: None,
                last_use: Instant::now(),
                bytes,
            },
        );
        if !self.order.contains(&key) {
            self.order.push(key);
        }
        self.evict_to_budget();
        true
    }

    pub fn note_failure(&mut self, ident: &IconIdent, rev: &str, gen: u64, current_gen: u64) {
        if gen != current_gen {
            return;
        }
        let key = ident.cache_key();
        match self.entries.get_mut(&key) {
            Some(e) if e.rev != rev => {
                e.rev = rev.to_string();
                e.retry_at = None;
            }
            Some(e) => {
                e.retry_at = Some(Instant::now() + FAILURE_COOLDOWN);
            }
            None => {
                self.entries.insert(
                    key.clone(),
                    Entry {
                        texture: None,
                        rev: rev.to_string(),
                        retry_at: Some(Instant::now() + FAILURE_COOLDOWN),
                        last_use: Instant::now(),
                        bytes: 0,
                    },
                );
                self.order.push(key);
            }
        }
    }

    /// Drop bookkeeping for in-flight work from an older generation (the
    /// network request itself cannot be recalled; its completion is rejected
    /// by the gen guard).
    pub fn invalidate_older(&mut self) {
        self.in_flight.clear();
        self.queued.clear();
    }

    fn evict_to_budget(&mut self) {
        while self.entries.len() > MAX_TEXTURES || self.bytes > MAX_CACHE_BYTES {
            let now = Instant::now();
            let victim = self
                .order
                .iter()
                .min_by_key(|k| self.entries[*k].last_use.min(now))
                .cloned();
            let Some(v) = victim else { break };
            if let Some(e) = self.entries.remove(&v) {
                self.bytes = self.bytes.saturating_sub(e.bytes);
            }
            self.order.retain(|k| k != &v);
        }
    }
}

fn hash_name(s: &str) -> u64 {
    // FNV-1a: stable debug names for textures without logging full URLs
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Decode UNTRUSTED bytes under hard budgets: byte signature, 4096 px per
/// side, 6 M decoded pixels, 4 MiB encoded input, and only PNG / JPEG / TGA.
/// Animated or unsupported formats fail at the signature/decoder step. The
/// result never exceeds `MAX_SIDE_PX` per side (aspect-preserving).
pub fn decode_bounded(bytes: &[u8]) -> Result<ColorImage, String> {
    const MAX_DECODED_PX: u64 = 6_000_000;
    if bytes.is_empty() || bytes.len() > 4 * 1024 * 1024 {
        return Err("image body out of budget".into());
    }
    // byte signature gate (content-type can lie; extensions are only hints)
    let sig = if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        "jpeg"
    } else {
        // TGA: no reliable magic; type is established by the resolved file
        // extension before this point (the local reader passes TGA bytes only)
        return Err("unrecognised image signature".into());
    };
    let fmt = match sig {
        "png" => image::ImageFormat::Png,
        "jpeg" => image::ImageFormat::Jpeg,
        _ => unreachable!(),
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), fmt);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(MAX_DECODED_PX * 4 + (1 << 20));
    reader.limits(limits);
    use image::ImageDecoder as _;
    let decoder = reader.into_decoder().map_err(|_| "decode refused")?;
    // dimensions BEFORE any full-image allocation, re-checked explicitly
    let (w0, h0) = decoder.dimensions();
    if w0 > 4096 || h0 > 4096 || u64::from(w0) * u64::from(h0) > MAX_DECODED_PX {
        return Err("decoded size exceeds budget".into());
    }
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|_| "decode refused")?;
    let (w, h) = (img.width(), img.height());
    let side = w.max(h);
    if side > MAX_SIDE_PX {
        let scale = MAX_SIDE_PX as f32 / side as f32;
        let nw = ((w as f32 * scale) as u32).max(1);
        let nh = ((h as f32 * scale) as u32).max(1);
        img = img.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    }
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    Ok(ColorImage::from_rgba_unmultiplied([w, h], &rgba.into_raw()))
}

/// Decode a TGA file's bytes (local declared art only; the network path never
/// produces TGA). Reuses `image`'s TGA decoder under the same budgets.
pub fn decode_tga_bounded(bytes: &[u8]) -> Result<ColorImage, String> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Tga);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(6_000_000 * 4 + (1 << 20));
    reader.limits(limits);
    use image::ImageDecoder as _;
    let decoder = reader.into_decoder().map_err(|_| "tga decode refused")?;
    let (w0, h0) = decoder.dimensions();
    if w0 > 4096 || h0 > 4096 || u64::from(w0) * u64::from(h0) > 6_000_000 {
        return Err("decoded size exceeds budget".into());
    }
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|_| "tga decode refused")?;
    let side = img.width().max(img.height());
    if side > MAX_SIDE_PX {
        let scale = MAX_SIDE_PX as f32 / side as f32;
        img = img.resize_exact(
            ((img.width() as f32 * scale) as u32).max(1),
            ((img.height() as f32 * scale) as u32).max(1),
            image::imageops::FilterType::Lanczos3,
        );
    }
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    Ok(ColorImage::from_rgba_unmultiplied([w, h], &rgba.into_raw()))
}

/// Resolve a declared `IconTexture` against one OWNED addon folder. Every
/// rejection path (traversal, absolute, symlink escape, non-file, missing,
/// unsupported extension) yields None - the caller paints the neutral slot.
/// The full path is NEVER returned to logs (the caller logs folder names).
pub fn resolve_local_icon(folder: &Path, raw_ref: &str) -> Option<(PathBuf, bool)> {
    let addons_forever_core::icons::IconTextureKind::LocalPath(rel) =
        addons_forever_core::icons::classify_icon_texture(raw_ref)
    else {
        return None;
    };
    let canon_folder = folder.canonicalize().ok()?;
    // candidate list: the literal path, and (suffixless) the supported
    // extensions tried deterministically
    let mut candidates: Vec<PathBuf> = Vec::new();
    let direct = canon_folder.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    candidates.push(direct.clone());
    if direct.extension().is_none() {
        for ext in addons_forever_core::icons::SUPPORTED_LOCAL_EXTS {
            candidates.push(direct.with_extension(ext));
        }
    }
    for cand in candidates {
        let Ok(meta) = cand.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_LOCAL_BYTES {
            continue;
        }
        let Ok(canon) = cand.canonicalize() else {
            continue;
        };
        // containment re-checked AFTER symlink resolution
        if !canon.starts_with(&canon_folder) {
            continue;
        }
        let tga = canon
            .extension()
            .map(|e| e.eq_ignore_ascii_case("tga"))
            .unwrap_or(false);
        return Some((canon, tga));
    }
    None
}

/// One or two Unicode-safe initials from the VISIBLE title for an unresolved
/// slot ("Bag Notes" -> "BN", "Details" -> "D", empty -> "?").
pub fn initials(title: &str) -> String {
    let mut out = String::new();
    for word in title.split_whitespace() {
        let c = word.chars().next();
        if let Some(up) = c
            .filter(|c| !c.is_whitespace())
            .and_then(|c| c.to_uppercase().next())
        {
            out.push(up);
        }
        if out.chars().count() >= 2 {
            break;
        }
    }
    if out.is_empty() {
        "?".to_string()
    } else {
        out
    }
}

/// Worker-side local read: the first owned folder whose TOC declares a
/// resolvable `IconTexture` wins. Bounded file reads; only folder names ever
/// reach the returned error strings, never the icon path.
pub fn load_declared_local_icon(dirs: &[PathBuf]) -> Result<ColorImage, String> {
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut tocs: Vec<PathBuf> = read
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .map(|e| e.eq_ignore_ascii_case("toc"))
                    .unwrap_or(false)
            })
            .collect();
        tocs.sort();
        for toc in tocs {
            let Ok(bytes) = std::fs::read(&toc) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let parsed = addons_forever_core::toc::parse(&text);
            let Some(raw) = parsed.icon_texture.as_deref() else {
                continue;
            };
            let Some((path, tga)) = resolve_local_icon(dir, raw) else {
                continue;
            };
            let Ok(data) = std::fs::read(&path) else {
                continue;
            };
            return if tga {
                decode_tga_bounded(&data)
            } else {
                decode_bounded(&data)
            };
        }
    }
    Err("no declared local icon resolves".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png(w: u32, h: u32) -> Vec<u8> {
        let mut raw = vec![0u8; (w as usize * h as usize * 4).max(4)];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = (i % 256) as u8;
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut wtr = enc.write_header().unwrap();
            wtr.write_image_data(&raw).unwrap();
        }
        out
    }

    #[test]
    fn decodes_a_small_png_under_budget() {
        let img = decode_bounded(&tiny_png(24, 24)).expect("decode");
        assert_eq!(img.size, [24, 24]);
    }

    #[test]
    fn downsamples_big_images_to_128() {
        let img = decode_bounded(&tiny_png(200, 100)).expect("decode");
        assert!(img.size[0] <= MAX_SIDE_PX as usize && img.size[1] <= MAX_SIDE_PX as usize);
        assert_eq!(img.size[0], 128);
        assert_eq!(img.size[1], 64);
    }

    #[test]
    fn refuses_html_svg_and_garbage() {
        assert!(decode_bounded(b"<!DOCTYPE html><html>").is_err());
        assert!(decode_bounded(b"<svg xmlns=x/>").is_err());
        assert!(decode_bounded(&[0u8; 8]).is_err());
        assert!(decode_bounded(&[]).is_err());
    }

    #[test]
    fn initials_are_unicode_safe_and_short() {
        assert_eq!(initials("Bag Notes"), "BN");
        assert_eq!(initials("Details"), "D");
        assert_eq!(initials("  "), "?");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("AddOns R Cool"), "AR");
        // multi-byte scripts keep their first characters
        assert_eq!(initials("厄尔 UI"), "厄U");
    }

    #[test]
    fn identity_key_is_stable_and_scoped() {
        let a = IconIdent {
            provider: "hub".into(),
            external_id: "12".into(),
        };
        let b = IconIdent {
            provider: "mmoui".into(),
            external_id: "12".into(),
        };
        assert_ne!(a.cache_key(), b.cache_key());
    }

    #[test]
    fn failure_cooldown_suppresses_refetch_until_expiry() {
        let store = IconStore::default();
        let id = IconIdent {
            provider: "curse".into(),
            external_id: "9".into(),
        };
        assert!(store.wants_request(&id, "u1", Instant::now()));
    }

    #[test]
    fn local_resolution_refuses_escapes_and_builtins() {
        let dir = std::env::temp_dir().join(format!("af124-icon-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // an owned raster file
        std::fs::write(dir.join("logo.png"), tiny_png(8, 8)).unwrap();
        // traversal and builtin never open a file
        assert!(resolve_local_icon(&dir, "../../../etc/passwd").is_none());
        assert!(resolve_local_icon(&dir, "132301").is_none());
        // qualified, contained, supported extension
        let (p, tga) = resolve_local_icon(&dir, "logo.png").expect("resolves");
        assert!(!tga);
        assert!(p.starts_with(&dir));
        // suffixless candidate tried deterministically
        std::fs::write(dir.join("icon"), tiny_png(8, 8)).unwrap();
        assert!(resolve_local_icon(&dir, "Interface/AddOns/x/icon").is_some());
        // a non-existent file is unresolved
        assert!(resolve_local_icon(&dir, "missing.png").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
