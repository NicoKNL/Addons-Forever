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
pub const MAX_LOCAL_BYTES: u64 = 4 * 1024 * 1024;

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

/// Scan hints can omit the logo. A later check deposits full metadata in
/// cached_remote. Only accept that record for the exact installed binding.
pub fn installed_art(row: &addons_forever_core::store::AddonState) -> Option<&str> {
    let valid =
        |url: &&str| addons_forever_core::icons::provider_image_allowed(row.provider.as_str(), url);
    row.cached_remote
        .as_ref()
        .filter(|m| m.provider == row.provider && m.external_id == row.external_id)
        .and_then(|m| m.icon_url.as_deref())
        .filter(valid)
        .or_else(|| row.icon_url.as_deref().filter(valid))
}

/// THE single revision formula - the worker stamps completions with exactly
/// what the request site computed.
pub fn revision_of(url: Option<&str>, local_dirs: &[PathBuf]) -> String {
    // A changed folder set can change the local fallback even with the same
    // remote URL. Keep the revision internal and never log it.
    format!("{url:?}|{local_dirs:?}")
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
    /// One outstanding revision per identity, from dispatch through completion.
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
    }

    pub fn texture_for(&mut self, ident: &IconIdent, rev: &str) -> Option<TextureHandle> {
        let entry = self.entries.get_mut(&ident.cache_key())?;
        if entry.rev != rev {
            return None;
        }
        entry.last_use = Instant::now();
        entry.texture.clone()
    }

    /// Request absent art or a changed revision, respecting the cooldown.
    /// A cooldown (a failure, or a local fallback awaiting a remote retry)
    /// suppresses the request until it expires, whatever the texture state;
    /// a final texture with no pending retry is done.
    pub fn wants_request(&self, ident: &IconIdent, rev: &str, now: Instant) -> bool {
        let key = ident.cache_key();
        match self.entries.get(&key) {
            Some(e) if e.rev == rev => {
                if e.retry_at.is_some_and(|t| now < t) {
                    return false;
                }
                !(e.texture.is_some() && e.retry_at.is_none())
            }
            _ => true,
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
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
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

    /// Accept a LOCAL fallback image shown because the remote fetch failed
    /// transiently. The art is displayed now, but a cooldown is kept so a
    /// later retry can upgrade to the real project artwork.
    pub fn insert_fallback_ready(
        &mut self,
        ident: &IconIdent,
        rev: &str,
        gen: u64,
        current_gen: u64,
        image: ColorImage,
        ctx: &egui::Context,
    ) -> bool {
        if !self.insert_ready(ident, rev, gen, current_gen, image, ctx) {
            return false;
        }
        // ARC-127 v3: keep a cooldown on the fallback entry so a later
        // retry can fetch the real remote art (a no-op if the entry was
        // already evicted over budget).
        if let Some(e) = self.entries.get_mut(&ident.cache_key()) {
            e.retry_at = Some(Instant::now() + FAILURE_COOLDOWN);
        }
        true
    }

    pub fn note_failure(&mut self, ident: &IconIdent, rev: &str, gen: u64, current_gen: u64) {
        if gen != current_gen {
            return;
        }
        let key = ident.cache_key();
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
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
        if !self.order.contains(&key) {
            self.order.push(key);
        }
        self.evict_to_budget();
    }

    /// Drop bookkeeping for in-flight work from an older generation (the
    /// network request itself cannot be recalled; its completion is rejected
    /// by the gen guard).
    pub fn invalidate_older(&mut self) {
        self.in_flight.clear();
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
    let normalized = raw_ref.trim().replace('\\', "/");
    let prefix = "Interface/AddOns/";
    if normalized
        .get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
    {
        let (owner, _) = normalized.get(prefix.len()..)?.split_once('/')?;
        if !owner.eq_ignore_ascii_case(folder.file_name()?.to_str()?) {
            return None;
        }
    }
    if let Some(ext) = Path::new(&rel).extension() {
        if !addons_forever_core::icons::SUPPORTED_LOCAL_EXTS
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(*e))
        {
            return None;
        }
    }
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
        let c = word.chars().find(|c| c.is_alphanumeric());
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

fn read_limited(file: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn owned_image(
    root: &Path,
    name: &str,
    flavor: addons_forever_core::flavor::Flavor,
) -> Option<ColorImage> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return None;
    }
    let dir = root.join(name).canonicalize().ok()?;
    if dir.parent()? != root || !dir.file_name()?.to_str()?.eq_ignore_ascii_case(name) {
        return None;
    }
    let toc = addons_forever_core::toc::find_toc(&dir, name, flavor)?
        .canonicalize()
        .ok()?;
    if toc.parent()? != dir.as_path() || !toc.extension()?.eq_ignore_ascii_case("toc") {
        return None;
    }
    let bytes = read_limited(&toc, 1024 * 1024)?;
    let parsed = addons_forever_core::toc::parse(&addons_forever_core::toc::decode_text(&bytes));
    let (path, tga) = resolve_local_icon(&dir, parsed.icon_texture.as_deref()?)?;
    let data = read_limited(&path, MAX_LOCAL_BYTES)?;
    if tga {
        decode_tga_bounded(&data).ok()
    } else {
        decode_bounded(&data).ok()
    }
}

/// Resolve the same effective root as a scan, including auto-detection.
/// Only the worker should call this function. Do not return paths to the UI.
pub fn load_declared_local_icon(
    cfg: &addons_forever_core::config::AppConfig,
    dirs: &[PathBuf],
) -> Result<ColorImage, String> {
    if !dirs.is_empty() {
        if let Some(root) = cfg.addons_dir().and_then(|root| root.canonicalize().ok()) {
            for name in dirs.iter().filter_map(|path| path.to_str()) {
                if let Some(img) = owned_image(&root, name, cfg.app.flavor) {
                    return Ok(img);
                }
            }
        }
    }
    Err("no supported declared icon".into())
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
        assert_eq!(initials("Angleur - Fishing"), "AF");
        assert_eq!(initials("CCat - CopyChat"), "CC");
        assert_eq!(initials("Bag Notes"), "BN");
        assert_eq!(initials("Details"), "D");
        assert_eq!(initials("  "), "?");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("AddOns R Cool"), "AR");
        // multi-byte scripts keep their first characters
        assert_eq!(initials("厄尔 UI"), "厄U");
    }

    #[test]
    fn af3_restart_hint_gets_its_own_checked_art_only() {
        use addons_forever_core::types::RemoteMeta;
        let mut row = crate::snapshot::snap_addon("curse:2382", "Sample", "Sample", "1.0", None, 0);
        assert_eq!(installed_art(&row), None);
        let logo = "https://media.forgecdn.net/avatars/12/34/logo.png";
        row.cached_remote = Some(RemoteMeta {
            provider: row.provider,
            external_id: row.external_id.clone(),
            name: row.name.clone(),
            icon_url: Some(logo.to_string()),
            author: None,
            description: None,
            site_url: None,
            repo_url: None,
            downloads: None,
            updated_at: None,
            files: vec![],
        });
        assert_eq!(installed_art(&row), Some(logo));
        row.external_id = "another".into();
        assert_eq!(installed_art(&row), None);
    }

    #[test]
    fn af3_offline_uses_declared_local_art_from_effective_root() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("Sample");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("Sample.toc"),
            "## Title: Sample\n## IconTexture: Interface\\AddOns\\Sample\\logo\n",
        )
        .unwrap();
        std::fs::write(dir.join("logo.png"), tiny_png(23, 19)).unwrap();
        let mut cfg = addons_forever_core::config::AppConfig::default();
        cfg.app.addons_dir = Some(temp.path().to_string_lossy().into_owned());
        cfg.network.offline = true;
        let img = load_declared_local_icon(&cfg, &["Sample".into()]).unwrap();
        assert_eq!(img.size, [23, 19]);
        assert!(load_declared_local_icon(&cfg, &["../Sample".into()]).is_err());
        assert!(load_declared_local_icon(&cfg, std::slice::from_ref(&dir)).is_err());
        assert!(resolve_local_icon(&dir, "Interface/AddOns/Other/logo").is_none());
        let _ = resolve_local_icon(&dir, "a文字文字文字文字文字文字文字/icon.png");
    }

    /// ARC-127 v3: the kit's offline icon fixtures (Engineering/Offline-test)
    /// reproduced in a temp dir. BlueKey (a declared full path) and GreenArrow
    /// (a suffixless reference) resolve to their own PNG; NoPicture (no
    /// declaration), NumericIcon (a game file ID the raster decoder refuses)
    /// and WrongOwner (a cross-folder reference with a decoy logo inside) all
    /// fall back to initials - neither picture is acceptable for WrongOwner.
    #[test]
    fn af3_offline_fixture_outcomes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Interface/AddOns");
        let mk = |name: &str, icon: Option<&str>, with_logo: bool| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let mut toc = format!("## Interface: 16001\n## Title: {name}\n## Version: 1.0\n");
            if let Some(i) = icon {
                toc.push_str(&format!("## IconTexture: {i}\n"));
            }
            std::fs::write(dir.join(format!("{name}.toc")), toc).unwrap();
            if with_logo {
                std::fs::write(dir.join("logo.png"), tiny_png(8, 8)).unwrap();
            }
        };
        mk(
            "BlueKey",
            Some("Interface\\AddOns\\BlueKey\\logo.png"),
            true,
        );
        mk(
            "GreenArrow",
            Some("Interface\\AddOns\\GreenArrow\\logo"),
            true,
        );
        mk("NoPicture", None, false);
        mk("NumericIcon", Some("132301"), false);
        mk(
            "WrongOwner",
            Some("Interface\\AddOns\\BlueKey\\logo.png"),
            true,
        );
        let mut cfg = addons_forever_core::config::AppConfig::default();
        cfg.app.addons_dir = Some(root.to_string_lossy().into_owned());
        cfg.network.offline = true;
        let load = |name: &str| load_declared_local_icon(&cfg, &[PathBuf::from(name)]);
        assert!(
            load("BlueKey").is_ok(),
            "a declared full path shows its own art"
        );
        assert!(
            load("GreenArrow").is_ok(),
            "a suffixless reference finds the PNG"
        );
        assert!(load("NoPicture").is_err(), "no declaration yields initials");
        assert!(
            load("NumericIcon").is_err(),
            "a game file ID is not decodable"
        );
        assert!(
            load("WrongOwner").is_err(),
            "a cross-folder reference is rejected (neither picture)"
        );
    }

    #[test]
    fn af3_cache_replaces_charges_and_bounds_failures() {
        let ctx = egui::Context::default();
        let mut store = IconStore::default();
        let mut id = IconIdent {
            provider: "curse".into(),
            external_id: "1".into(),
        };
        for rev in ["a", "b"] {
            let img = decode_bounded(&tiny_png(12, 12)).unwrap();
            assert!(store.insert_ready(&id, rev, 1, 1, img, &ctx));
        }
        assert_eq!(store.bytes, 12 * 12 * 4);
        assert!(store.texture_for(&id, "a").is_none());
        assert!(store.texture_for(&id, "b").is_some());
        store.note_failure(&id, "c", 1, 1);
        assert!(store.texture_for(&id, "c").is_none());
        assert_eq!(store.bytes, 0);
        for i in 0..MAX_TEXTURES + 10 {
            id.external_id = i.to_string();
            store.note_failure(&id, "d", 1, 1);
        }
        assert!(store.entries.len() <= MAX_TEXTURES);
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
        let mut store = IconStore::default();
        let id = IconIdent {
            provider: "curse".into(),
            external_id: "9".into(),
        };
        let now = Instant::now();
        assert!(store.wants_request(&id, "u1", now));
        store.note_failure(&id, "u1", 1, 1);
        assert!(!store.wants_request(&id, "u1", now));
        assert!(store.wants_request(&id, "u2", now));
        assert!(store.wants_request(&id, "u1", Instant::now() + FAILURE_COOLDOWN));
    }

    /// ARC-127 v3: a local fallback shown after a transient remote failure
    /// is displayed now but keeps a cooldown, so a later retry can upgrade
    /// to the real project artwork; a final remote image is not re-requested.
    #[test]
    fn af3_local_fallback_allows_a_later_remote_retry() {
        let ctx = egui::Context::default();
        let mut store = IconStore::default();
        let id = IconIdent {
            provider: "curse".into(),
            external_id: "5".into(),
        };
        let img = decode_bounded(&tiny_png(8, 8)).unwrap();
        assert!(store.insert_fallback_ready(&id, "u1", 1, 1, img, &ctx));
        assert!(
            store.texture_for(&id, "u1").is_some(),
            "the local fallback art is shown"
        );
        assert!(
            !store.wants_request(&id, "u1", Instant::now()),
            "the cooldown suppresses an immediate retry"
        );
        assert!(
            store.wants_request(&id, "u1", Instant::now() + FAILURE_COOLDOWN),
            "a later retry is allowed"
        );
        // a final remote image needs no retry
        let img2 = decode_bounded(&tiny_png(8, 8)).unwrap();
        assert!(store.insert_ready(&id, "u2", 1, 1, img2, &ctx));
        assert!(
            !store.wants_request(&id, "u2", Instant::now() + FAILURE_COOLDOWN * 2),
            "final art is not re-requested"
        );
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
        assert!(resolve_local_icon(&dir, "Interface/AddOns/x/icon").is_none());
        let name = dir.file_name().unwrap().to_string_lossy();
        assert!(resolve_local_icon(&dir, &format!("Interface/AddOns/{name}/icon")).is_some());
        // a non-existent file is unresolved
        assert!(resolve_local_icon(&dir, "missing.png").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
