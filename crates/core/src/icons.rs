//! Addon project-art identity resolution (offline half).
//!
//! The rules come straight from the implementation contract: a project image
//! is the addon's OWN declared art or the provider's chosen thumbnail for
//! THIS provider + external id - never a name match, category guess, or a
//! nearby search hit. Local `IconTexture` values are data from a potentially
//! untrusted addon, so the path is validated before it is ever opened, and
//! anything that is not a qualified, contained, decodable raster resolves to
//! "unresolved" (a neutral initials slot). No disk cache, no archive
//! extraction, no game-icon fetch.

/// What a TOC `## IconTexture:` value says about artwork.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconTextureKind {
    /// A relative texture path the addon references. The raw (already
    /// normalized) path is kept; the caller verifies it is inside the addon
    /// folder on disk before reading.
    LocalPath(String),
    /// A built-in game texture referenced by bare name or numeric ID, or an
    /// `IconAtlas:` reference: deliberately UNRESOLVED (no game client read).
    Builtin,
    /// Empty or unusable.
    None,
}

/// The extensions the local decoder accepts (raster only). BLP is refused
/// until a bounded decoder and fixtures exist; animated/SVG/HTML never arrive
/// here (the network path rejects them before decode).
pub const SUPPORTED_LOCAL_EXTS: &[&str] = &["png", "jpg", "jpeg", "tga", "gif", "bmp"];

/// Classify one `IconTexture` value. Traversal, absolute paths, drive
/// prefixes, UNC, alternate streams, special devices, URLs, and unqualified
/// bare names all become non-local. A qualified relative path with a
/// supported extension is returned normalized to forward slashes; a
/// suffixless path is returned too (the reader tries known extensions only).
pub fn classify_icon_texture(raw: &str) -> IconTextureKind {
    let v = raw.trim();
    if v.is_empty() {
        return IconTextureKind::None;
    }
    // a purely numeric texture ID
    if v.chars().all(|c| c.is_ascii_digit()) {
        return IconTextureKind::Builtin;
    }
    // an explicit URL / scheme
    if v.contains("://") || v.starts_with("//") {
        return IconTextureKind::None;
    }
    // Windows alternate data stream, drive letter, or UNC
    if v.contains(':') || v.starts_with('\\') || v.starts_with('/') {
        // ':' before the first separator = drive/NTFS stream; reject outright
        // (a drive prefix like `C:\` or a `name:stream`).
        return IconTextureKind::None;
    }
    // Backslashes are Windows separators; normalize but reject `..` and `.`.
    let unified = v.replace('\\', "/");
    // Special-device names (case-insensitive), qualified or not.
    let first = unified.split('/').next().unwrap_or("");
    if is_special_device(first) {
        return IconTextureKind::None;
    }
    // qualified = addressed through a directory in its ORIGINAL shape
    // (`Interface/AddOns/x/icon` is a file reference; a bare `INV_Misc_Bag`
    // is an unqualified game texture name)
    let qualified = unified.contains('/');
    let mut rel = unified.clone();
    // Strip an Interface/AddOns/<...>/ prefix ONLY when the addon-folder
    // portion is present; the reader re-checks containment before opening,
    // so a wrong prefix simply fails to resolve (never escapes the folder).
    for prefix in ["Interface/AddOns/", "interface/addons/"] {
        if let Some(stripped) = strip_prefix_ci_local(&rel, prefix) {
            // keep everything after <owned folder>/ (the folder token may be
            // the addon's own; the reader maps it against the real folder)
            if let Some(after_folder) = stripped.split_once('/') {
                rel = after_folder.1.to_string();
            }
            break;
        }
    }
    for comp in rel.split('/') {
        if comp == ".." || comp == "." {
            // traversal (or a self-reference dressed up as a path): the
            // addon is not trusted to name the folder; refuse the art.
            return IconTextureKind::Builtin;
        }
        if comp.is_empty() {
            return IconTextureKind::None;
        }
    }
    if !qualified && !has_supported_ext(&rel) {
        // A bare token with no directory and no known extension is an atlas /
        // game texture name, not a file this app may read.
        return IconTextureKind::Builtin;
    }
    IconTextureKind::LocalPath(rel)
}

fn has_supported_ext(path: &str) -> bool {
    match path.rsplit_once('.') {
        Some((_, ext)) => SUPPORTED_LOCAL_EXTS.contains(&ext.to_ascii_lowercase().as_str()),
        None => false,
    }
}

fn is_special_device(name: &str) -> bool {
    const DEVICES: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3",
    ];
    DEVICES.contains(&name.to_ascii_lowercase().as_str())
}

/// Case-insensitive prefix strip (ASCII), returning the remainder.
fn strip_prefix_ci_local<'a>(hay: &'a str, needle: &str) -> Option<&'a str> {
    if hay.len() < needle.len() {
        return None;
    }
    if hay[..needle.len()].eq_ignore_ascii_case(needle) {
        Some(&hay[needle.len()..])
    } else {
        None
    }
}

/// The reviewed provider-image hosts and their expected static path shapes
/// (Project-Icons.txt section 3). Keyed by the existing `ProviderKind::as_str`
/// keys ("curse", "tukui", "hub"). Any other host, path, or the GitHub owner
/// avatar is rejected. This is the ARTWORK policy; it grants no other network
/// permission.
pub fn provider_image_allowed(provider: &str, url: &str) -> bool {
    let u = match parse_https(url) {
        Some(p) => p,
        None => return false,
    };
    match (provider, u.host, u.path) {
        ("curse", "media.forgecdn.net", p) => p.starts_with("/avatars/"),
        ("tukui", "storage.tukui.org", p) => p.starts_with('/') && image_file(p),
        ("hub", "hub.wowup.io", p) => p.starts_with("/img/"),
        _ => false,
    }
}

struct Parsed<'a> {
    host: &'a str,
    path: &'a str,
}

/// Minimal HTTPS parser: default port only, no credentials, no IP literals,
/// no lookalike or unsafe encodings, and no query/fragment for image hosts.
fn parse_https(url: &str) -> Option<Parsed<'_>> {
    let rest = url.strip_prefix("https://")?;
    if rest.contains('@') {
        return None; // credentials
    }
    let (authority, path_and_after) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains(':') {
        // only an explicit default port is allowed
        let (h, port) = authority.split_once(':')?;
        if port != "443" {
            return None;
        }
        // IP literal check on the host part
        if is_ip_literal(h) {
            return None;
        }
    } else if is_ip_literal(authority) {
        return None;
    }
    if path_and_after.contains('?') || path_and_after.contains('#') {
        return None;
    }
    if path_and_after.contains('%') {
        return None; // reject percent-encodings in the conservative allowlist
    }
    Some(Parsed {
        host: authority.split(':').next().unwrap_or(authority),
        path: path_and_after,
    })
}

fn is_ip_literal(h: &str) -> bool {
    // IPv4 (all digits and dots) or IPv6 (contains a colon)
    h.contains(':') || (!h.is_empty() && h.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn image_file(path: &str) -> bool {
    matches!(
        path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()),
        Some(e) if ["jpg","jpeg","png","webp"].contains(&e.as_str())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_local_texture_paths() {
        assert_eq!(
            classify_icon_texture("Interface\\AddOns\\ElvUI\\Media\\Logo.tga"),
            IconTextureKind::LocalPath("Media/Logo.tga".into())
        );
        assert_eq!(
            classify_icon_texture("Icon.tga"),
            IconTextureKind::LocalPath("Icon.tga".into())
        );
    }

    #[test]
    fn rejects_traversal_absolute_and_devices() {
        assert_eq!(
            classify_icon_texture("../../etc/passwd"),
            IconTextureKind::Builtin
        );
        assert_eq!(classify_icon_texture("/etc/passwd"), IconTextureKind::None);
        assert_eq!(
            classify_icon_texture("C:\\Windows\\evil.png"),
            IconTextureKind::None
        );
        assert_eq!(
            classify_icon_texture("\\\\srv\\share\\x.png"),
            IconTextureKind::None
        );
        assert_eq!(classify_icon_texture("NUL"), IconTextureKind::None);
    }

    #[test]
    fn game_builtin_ids_and_urls_are_unresolved() {
        assert_eq!(classify_icon_texture("132301"), IconTextureKind::Builtin);
        assert_eq!(
            classify_icon_texture("institution:grey"),
            IconTextureKind::None
        );
        assert_eq!(
            classify_icon_texture("https://x/y.png"),
            IconTextureKind::None
        );
    }

    #[test]
    fn unknown_bare_names_do_not_become_files() {
        // `INV_Misc_Bag_08` is a game icon name, not a readable file here.
        assert_eq!(
            classify_icon_texture("INV_Misc_Bag_08"),
            IconTextureKind::Builtin
        );
    }

    #[test]
    fn parses_icon_texture_field() {
        let toc = crate::toc::parse("## IconTexture: Interface\\AddOns\\Foo\\logo.png\n");
        assert_eq!(
            toc.icon_texture.as_deref(),
            Some("Interface\\AddOns\\Foo\\logo.png")
        );
    }

    #[test]
    fn provider_image_allowlist_is_narrow() {
        assert!(provider_image_allowed(
            "curse",
            "https://media.forgecdn.net/avatars/thumbnails/12/34/64/64/99.png"
        ));
        assert!(provider_image_allowed(
            "tukui",
            "https://storage.tukui.org/ElvUI.jpg"
        ));
        assert!(provider_image_allowed(
            "hub",
            "https://hub.wowup.io/img/addons/x.png"
        ));
        // GitHub owner avatars NEVER qualify for project art
        assert!(!provider_image_allowed(
            "github",
            "https://avatars.githubusercontent.com/u/123?v=4"
        ));
        // wrong host, http, credentials, port, query, IP literal, traversal
        assert!(!provider_image_allowed(
            "curse",
            "http://media.forgecdn.net/avatars/x.png"
        ));
        assert!(!provider_image_allowed(
            "curse",
            "https://evil.example/avatars/x.png"
        ));
        assert!(!provider_image_allowed(
            "curse",
            "https://media.forgecdn.net:8443/avatars/x.png"
        ));
        assert!(!provider_image_allowed(
            "curse",
            "https://media.forgecdn.net/avatars/x.png?token=1"
        ));
        assert!(!provider_image_allowed(
            "curse",
            "https://media.forgecdn.net/notavatars/x.png"
        ));
        assert!(!provider_image_allowed(
            "curse",
            "https://1.2.3.4/avatars/x.png"
        ));
    }
}
