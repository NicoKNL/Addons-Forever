//! Small shared helpers: paths, version comparison, atomic file writes.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Directory the app keeps its data in: next to the executable (portable app).
/// Precedence: the `--data-dir <dir>` CLI/GUI flag (passed to
/// [`data_dir_with_override`] by `main.rs`) wins over `ADDONS_FOREVER_DATA_DIR`,
/// which wins over the executable directory. The flag wins because the caller
/// typed it for this exact invocation; the env var is the ambient fallback.
pub fn data_dir() -> Result<PathBuf> {
    data_dir_with_override(None)
}

/// [`data_dir`] with the `--data-dir` override applied first.
pub fn data_dir_with_override(override_dir: Option<&Path>) -> Result<PathBuf> {
    let dir = match override_dir {
        Some(p) => p.to_path_buf(),
        None => match std::env::var("ADDONS_FOREVER_DATA_DIR") {
            Ok(dir) => PathBuf::from(dir),
            Err(_) => {
                let exe = std::env::current_exe()
                    .map_err(|e| Error::Config(format!("current_exe: {e}")))?;
                exe.parent()
                    .ok_or_else(|| Error::Config("exe has no parent dir".into()))?
                    .to_path_buf()
            }
        },
    };
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Write `bytes` to `path` atomically (tmp file + rename).
/// AF-IMP-1: the tmp name is unique per write (pid + counter). A shared
/// `addons-forever.tmp` let two writers (worker autosave + any second process)
/// interleave into each other's rename, corrupting what the rename picked up.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), n));
    let r = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r?;
    Ok(())
}

/// Loose, provider-agnostic version comparison key: leading numbers.
/// `"1.60.1-beta.2" -> [1, 60, 1, 2]` (non-numeric segments dropped).
///
/// AF-IMP4 O-2: a digit run too long for `u64` SATURATES at `u64::MAX` in
/// place. It used to fail `token.parse::<u64>()` and be silently dropped,
/// shifting every later token into an earlier position, so
/// `1.<21 digits>.2` keyed as `[1, 2]` — identical to `1.2` — and the
/// collision fed `pick_generic`, `file_rank` and the GUI sort keys. A clamped
/// token keeps its position and always compares >= any representable number.
pub fn version_key(v: &str) -> Vec<u64> {
    let mut out = Vec::new();
    for token in v.split(|c: char| !c.is_ascii_digit()) {
        if token.is_empty() {
            continue;
        }
        // checked accumulation (a 40-digit run overflows even u128): clamp
        let mut n: u128 = 0;
        let mut clamped = false;
        for b in token.as_bytes() {
            let d = (b - b'0') as u128;
            match n.checked_mul(10).and_then(|m| m.checked_add(d)) {
                Some(x) => n = x,
                None => {
                    clamped = true;
                    break;
                }
            }
        }
        out.push(if clamped || n > u64::MAX as u128 {
            u64::MAX
        } else {
            n as u64
        });
    }
    out
}

/// Trailing client tokens on published versions (`1.60.28-forever`,
/// `1.2.3_wotlk`) carry no ordering information; strip them before comparing.
pub fn strip_flavor_suffix(v: &str) -> String {
    const TOKENS: [&str; 9] = [
        "forever",
        "camelot",
        "mainline",
        "retail",
        "classic",
        "classic_beta",
        "tbc",
        "wotlk",
        "vanilla",
    ];
    let mut out = v.trim().to_lowercase();
    for tok in TOKENS {
        for sep in ["-", "_", " "] {
            if let Some(stripped) = out.strip_suffix(&format!("{sep}{tok}")) {
                out = stripped.to_string();
            }
        }
    }
    // parenthesized client labels: "OpenMap v0.8.13 (WoW Forever)"
    if let Some((head, tail)) = out.rsplit_once('(') {
        let inner = tail.strip_suffix(')');
        if let Some(inner) = inner {
            let words: Vec<&str> = inner
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|w| !w.is_empty())
                .collect();
            let is_flavor = |w: &str| w == "wow" || TOKENS.contains(&w);
            if !words.is_empty() && words.iter().all(|w| is_flavor(w)) {
                out = head.trim_end().to_string();
            }
        }
    }
    out
}

/// Alphanumeric runs with the separator that follows each:
/// `"1.0-rc1"` -> `[("1", '.'), ("0", '-'), ("rc1", None)]`. Keeps the
/// separators (which the old `split` dropped) so the caller can tell a `.`
/// core join from a `-`/`_`/space/`+` qualifier boundary.
fn version_tokens(s: &str) -> Vec<(String, Option<char>)> {
    let mut out: Vec<(String, Option<char>)> = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push((std::mem::take(&mut cur), Some(c)));
        }
    }
    if !cur.is_empty() {
        out.push((cur, None));
    }
    out
}

/// Collapse everything after the core into the neutral `(0, "")` placeholder
/// (a trailing `(0, "")` is exactly what the comparison pads with, so the
/// qualifier never shifts the positional comparison).
fn collapse_qualifier(out: &mut Vec<(i64, String)>, consumed_inclusive: usize, total: usize) {
    if consumed_inclusive + 1 < total {
        out.push((0, String::new()));
    }
}

/// Prerelease segment marker (AF-PR3C, semver precedence): a prerelease tail
/// (`-beta1`, `-rc.2`) sorts BELOW the release of the same core, and the
/// padded release tail `(0, "")` is exactly that release side, so the marker
/// must be a negative number — `-1` is below every core digit and below the
/// `(0, "")` padding, and equal markers order by their tag.
const PRERELEASE: i64 = -1;

/// Recognized prerelease keywords, mapped to the canonical label the packed
/// tag rides (`pr` is the GitHub-release alias of `rc`). The labels sort
/// lexicographically in the canonical order alpha < beta < rc.
fn prerelease_keyword(word: &str) -> Option<&'static str> {
    match word {
        "alpha" => Some("alpha"),
        "beta" => Some("beta"),
        "rc" | "pr" => Some("rc"),
        _ => None,
    }
}

/// Canonical prerelease tag: keyword + zero-padded digits (`beta1` ->
/// `beta0001`), so a byte-wise compare of tags is the prerelease ordering
/// (beta1 < beta2 < beta10; keyword order alpha < beta < rc). Digits longer
/// than the 8-byte tag budget keep their raw length (the documented packed-
/// form limit, unchanged; `version_cmp` remains the authority).
fn prerelease_tag(label: &str, digits: &str) -> String {
    let width = 8usize.saturating_sub(label.len());
    if digits.len() > width {
        format!("{label}{digits}")
    } else {
        format!("{label}{}{digits}", "0".repeat(width - digits.len()))
    }
}

/// `Some((PRERELEASE, tag))` for a canonical prerelease tail: `beta1`, `rc`,
/// `alpha2`, `rc.2`, `beta-11` — a recognized keyword with an optional
/// digit run, alone at the end of the string. `None` for everything else
/// (git-describe `2-g6eb1eac`, build tags, free text): those stay identity
/// qualifiers (AF-FIX V-1: text after a number carries no ordering).
fn prerelease_parts(toks: &[(String, Option<char>)], start: usize) -> Option<(i64, String)> {
    let (head, _) = toks.get(start)?;
    let lower = head.to_lowercase();
    let split = lower
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(lower.len());
    let label = prerelease_keyword(&lower[..split])?;
    let mut digits = lower[split..].to_string();
    if !digits.is_empty() {
        if !digits.bytes().all(|b| b.is_ascii_digit()) || toks.len() > start + 1 {
            return None;
        }
    } else {
        match toks.get(start + 1) {
            None => {}
            Some((t, None)) if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) => {
                digits = t.clone();
                if toks.len() > start + 2 {
                    return None;
                }
            }
            Some(_) => return None,
        }
    }
    Some((PRERELEASE, prerelease_tag(label, &digits)))
}

/// AF-PR3C: the WoW-style trailing letter suffix — `"1.0.7 c"` is `1.0.7c`
/// (a lone trailing letter after whitespace is the last core group's suffix,
/// the classic `1.0.7c`-style WoW version), NOT an identity qualifier.
fn wow_letter_suffix(toks: &[(String, Option<char>)], core_end: usize) -> Option<String> {
    let sep = toks.get(core_end)?.1?;
    if !sep.is_whitespace() {
        return None;
    }
    let (tail, tsep) = toks.get(core_end + 1)?;
    if tsep.is_some()
        || tail.len() != 1
        || !tail.bytes().all(|b| b.is_ascii_alphabetic())
        || toks.len() > core_end + 2
    {
        return None;
    }
    Some(tail.to_lowercase())
}

/// Split into `(number, letter-suffix)` segments: `"1.0.0d"` ->
/// `[(1,""),(0,""),(0,"d")]`, so letter suffixes order (`d` > `c`).
///
/// AF-FIX V-1: only the leading dotted numeric core carries ordering data.
/// The core is the maximal leading run of `digits[letter-suffix]` groups
/// joined by `.`; the FIRST group may carry a leading letter tag (`v`,
/// `ver`, a product word). The first non-`.` separator (`-`, `_`, space,
/// `+`) ends the core, and a text-only segment ends it too. Everything from
/// there on is a qualifier. Two qualifier classes are ORDERING data and are
/// kept (AF-PR3C): a WoW-style trailing ` letter` (`1.0.7 c` = `1.0.7c` >
/// `1.0.7`) and a semver prerelease tail (`-beta1`, `-rc.2`), which sorts
/// BELOW the release of the same version number (prerelease precedence).
/// Everything else collapses to the neutral `(0, "")` placeholder, so a
/// digit-bearing qualifier can never expose its digits as a version number:
/// `1.0.0-build5` / `1.60.28-2-g6eb1eac` compare EQUAL to `1.0.0` /
/// `1.60.28` (the documented rule: text after a number carries no ordering).
pub fn version_parts(v: &str) -> Vec<(i64, String)> {
    let toks = version_tokens(&strip_flavor_suffix(v));
    let mut out: Vec<(i64, String)> = Vec::new();
    let mut core_started = false;
    for (i, (seg, sep)) in toks.iter().enumerate() {
        let tag: String = seg
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let rest = &seg[tag.len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() && !core_started {
            // text-only leading segment: a product-name prefix ("OpenMap
            // v0.8.13", "Attune-Forever-v16001-45.zip", "auxForever 0.10.1")
            // carries no ordering information and must not shift the
            // positional comparison
            continue;
        }
        // A core group is `digits[letters]`; the leading letter tag is allowed
        // only on the first group. A text-only segment, or a letters-tagged
        // number after the core began, is a qualifier.
        let is_core_group = !digits.is_empty() && (tag.is_empty() || !core_started);
        if !is_core_group {
            collapse_qualifier(&mut out, i, toks.len());
            return out;
        }
        out.push((
            digits.parse::<u64>().unwrap_or(0) as i64,
            rest[digits.len()..].to_lowercase(),
        ));
        core_started = true;
        if *sep != Some('.') {
            // a non-`.` separator (or the end of the string) closes the core
            if let Some(letter) = wow_letter_suffix(&toks, i) {
                out.last_mut().unwrap().1 = letter;
                return out;
            }
            if let Some(p) = prerelease_parts(&toks, i + 1) {
                out.push(p);
                return out;
            }
            collapse_qualifier(&mut out, i, toks.len());
            return out;
        }
    }
    out
}

/// The letter tag of a core segment packed big-endian (lowercased, first 8
/// bytes, zero padded) so a numeric `u64` compare is a byte-wise string
/// compare: `""` -> 0, `"c"` -> 0x63_00…, `"rc1"` -> 0x726331_00…
fn pack_tag(tag: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    buf[..tag.len().min(8)].copy_from_slice(&tag[..tag.len().min(8)]);
    for b in buf.iter_mut() {
        *b = b.to_ascii_lowercase();
    }
    u64::from_be_bytes(buf)
}

/// The packed tail classification for [`version_sort_key`]: the letter
/// suffix rides the last core group's tag slot, the prerelease rides the
/// fixed marker slot pair, anything else is identity (collapse).
enum Tail {
    /// single trailing letter after whitespace (`1.0.7 c` = `1.0.7c`)
    Letter(u64),
    /// semver prerelease tag packed for the marker slot (`1.0.0-beta1`)
    Pre(u64),
    /// identity qualifier (`-build5`, git-describe, free text)
    Identity,
}

/// Trailing client labels (the [`strip_flavor_suffix`] token set, plus the
/// `WoW` word of the parenthesized form): the packed walk drops them from the
/// tail before the qualifier match, so `1.0.0-beta-forever` keys like the
/// stripped `1.0.0-beta` (the same equality `version_cmp` gives).
fn is_flavor_word(word: &[u8]) -> bool {
    matches!(
        String::from_utf8_lossy(word).to_lowercase().as_str(),
        "forever"
            | "camelot"
            | "mainline"
            | "retail"
            | "classic"
            | "tbc"
            | "wotlk"
            | "vanilla"
            | "wow"
    )
}

/// The packed twins of [`wow_letter_suffix`] and [`prerelease_parts`], over
/// the raw bytes of the string tail after the core closed at byte `at`.
fn classify_tail(b: &[u8], at: usize) -> Tail {
    let mut toks: Vec<(&[u8], Option<char>)> = Vec::new();
    let mut cur = at;
    let mut i = at;
    while i < b.len() {
        if b[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        if cur < i {
            toks.push((&b[cur..i], Some(b[i] as char)));
        }
        i += 1;
        cur = i;
    }
    if cur < b.len() {
        toks.push((&b[cur..], None));
    }
    // strip trailing client labels (the packed `strip_flavor_suffix`)
    while toks.last().is_some_and(|(t, _)| {
        !t.is_empty() && t.iter().all(|c| c.is_ascii_alphabetic()) && is_flavor_word(t)
    }) {
        toks.pop();
    }
    if let Some(last) = toks.last_mut() {
        last.1 = None; // the tail now ends at the string end
    }
    if toks.is_empty() {
        return Tail::Identity;
    }
    if toks.len() == 1
        && toks[0].1.is_none()
        && toks[0].0.len() == 1
        && toks[0].0[0].is_ascii_alphabetic()
        && b.get(at).is_some_and(|c| c.is_ascii_whitespace())
    {
        return Tail::Letter(pack_tag(toks[0].0));
    }
    let head = String::from_utf8_lossy(toks[0].0).to_lowercase();
    let split = head
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(head.len());
    let Some(label) = prerelease_keyword(&head[..split]) else {
        return Tail::Identity;
    };
    let mut digits = head[split..].to_string();
    if !digits.is_empty() {
        if !digits.bytes().all(|c| c.is_ascii_digit()) || toks.len() > 1 {
            return Tail::Identity;
        }
    } else {
        match toks.get(1) {
            None => {}
            Some((t, None)) if !t.is_empty() && t.iter().all(|c| c.is_ascii_digit()) => {
                digits = String::from_utf8_lossy(t).to_string();
                if toks.len() > 2 {
                    return Tail::Identity;
                }
            }
            Some(_) => return Tail::Identity,
        }
    }
    Tail::Pre(pack_tag(prerelease_tag(label, &digits).as_bytes()))
}

/// The fixed 18-slot key: 8 `(number, tag)` core pairs zero-padded, then the
/// marker pair — `(u64::MAX, u64::MAX)` for a release, `(0, pack_tag)` for a
/// prerelease (below the release marker: semver precedence). Fixed width keeps
/// `1` == `1.0` == `1.0.0` (the pairs pad `(0, 0)`, and both end on the same
/// release marker), the packed form of the `(0, "")` padding equality of
/// [`version_cmp`]. Core groups past the 8-pair budget are truncated (the
/// caller's string tiebreak decides, `version_cmp` remains the authority).
fn finish_packed(out: &mut Vec<u64>, tail: Tail) -> Vec<u64> {
    if let Tail::Letter(tag) = tail {
        if let Some(last) = out.last_mut() {
            *last = tag;
        }
    }
    while out.len() < 16 {
        out.push(0);
    }
    out.truncate(16);
    match tail {
        Tail::Pre(tag) => {
            out.push(0);
            out.push(tag);
        }
        _ => {
            out.push(u64::MAX);
            out.push(u64::MAX);
        }
    }
    std::mem::take(out)
}

/// AF-IMP4 I-1: the packed, allocation-light form of [`version_parts`] for
/// per-row SORT keys — 8 `(number, tag)` pairs where `tagN` is that
/// segment's lowercased letter tag packed by [`pack_tag`], plus the release/
/// prerelease marker pair (see [`finish_packed`]).
///
/// It implements exactly the AF-FIX V-1 core walk above plus the AF-PR3C
/// qualifier rules, so the lexicographic `Vec<u64>` order equals
/// [`version_cmp`]'s for every tag that fits 8 bytes (`c`, `d`, `rc1`,
/// `beta2`, …): the letter tag is ORDERING DATA, not a string afterthought,
/// a `v`/product prefix stays identity (`v1.0.0` keys equal to `1.0.0`), a
/// WoW-style ` letter` suffix rides its core group, and a prerelease sorts
/// below the release of the same core.
///
/// Why not just call [`version_parts`]? An `(i64, String)` per segment is an
/// allocation per segment on top of the `Vec`; the GUI caches one key per row
/// per sort, and at 300 rows x 300 frames that tripled the frame-path wall
/// time and blew the AF-P3-c frame budget. This is ONE fixed 18-`u64`
/// `Vec` per row, like [`version_key`] — plus the tags `version_key` throws
/// away.
///
/// The documented limits, identical to `version_parts`/`version_cmp` except:
/// a tag LONGER than 8 bytes is truncated, so two versions differing only
/// past byte 8 key equal (the caller's final string tiebreak decides, and
/// `version_cmp` remains the authority); digits-only parsing matches
/// `version_parts` (a `u64`-overflowing core number is 0, the AF-FIX V-1 rule
/// for this walk — see [`version_key`] for the saturating token key).
///
/// It does NOT call [`strip_flavor_suffix`]: the core walk stops at the first
/// non-`.` separator, so a trailing client label (`1.60.28-forever`,
/// `OpenMap v0.8.13 (WoW Forever)`) only earns the identity tail —
/// byte-identical to the stripped key, with no per-key String. Pinned
/// against `version_cmp` over the flavor-suffix corpus in the tests.
pub fn version_sort_key(v: &str) -> Vec<u64> {
    let b = v.as_bytes();
    let mut out: Vec<u64> = Vec::with_capacity(18);
    let mut core_started = false;
    let mut i = 0usize;
    while i < b.len() {
        let start = i;
        while i < b.len() && b[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if start == i {
            i += 1; // a separator: `version_tokens` keeps the runs, drops these
            continue;
        }
        let seg = &b[start..i];
        let mut t = 0usize;
        while t < seg.len() && seg[t].is_ascii_alphabetic() {
            t += 1;
        }
        let mut d = t;
        while d < seg.len() && seg[d].is_ascii_digit() {
            d += 1;
        }
        let has_digits = d > t;
        if !has_digits && !core_started {
            // text-only leading segment: a product-name prefix carries no
            // ordering information and must not shift the positional compare
            continue;
        }
        // a core group is `digits[letters]`; the leading letter tag is allowed
        // only on the FIRST group. Anything else opens the qualifier.
        if !has_digits || (t > 0 && core_started) {
            return finish_packed(&mut out, Tail::Identity);
        }
        let number = std::str::from_utf8(&seg[t..d])
            .ok()
            .and_then(|t| t.parse::<u64>().ok())
            .unwrap_or(0);
        out.push(number);
        out.push(pack_tag(&seg[d..]));
        core_started = true;
        if b.get(i) != Some(&b'.') {
            // a non-`.` separator (or the end of the string) closes the core
            return finish_packed(&mut out, classify_tail(b, i));
        }
        i += 1;
    }
    finish_packed(&mut out, Tail::Identity)
}

/// Compare two version strings with letter suffixes, WoW-style ` letter`
/// suffixes and semver prerelease precedence honored (`1.0.7 d` > `1.0.7 c`,
/// `12.0.0-beta1` > `11.9.3`, `12.0.0-beta1` < `12.0.0`).
///
/// AF-IMP4 I-1: [`version_sort_key`] is the packed, allocation-light key form
/// of this ordering (the GUI caches one per row).
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut pa, mut pb) = (version_parts(a), version_parts(b));
    let n = pa.len().max(pb.len());
    while pa.len() < n {
        pa.push((0, String::new()));
    }
    while pb.len() < n {
        pb.push((0, String::new()));
    }
    pa.cmp(&pb)
}

/// `Some(Ordering)`-style compare: returns true if `a` is newer than `b`.
pub fn version_is_newer(a: &str, b: &str) -> bool {
    version_cmp(a, b) == std::cmp::Ordering::Greater
}

/// Case-insensitive path lookup: resolve `rel` (with `/` separators) under `base`
/// matching file/dir names ignoring case (TOC include paths are case-insensitive on Windows).
pub fn lookup_ci(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = base.to_path_buf();
    for seg in rel.split(['/', '\\']) {
        match seg {
            "" | "." => continue,
            _ => {}
        }
        let mut found = None;
        if cur.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&cur) {
                for e in entries.flatten() {
                    if e.file_name().to_string_lossy().eq_ignore_ascii_case(seg) {
                        found = Some(e.path());
                        break;
                    }
                }
            }
        } else {
            // single file?
            if cur
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(seg))
            {
                found = Some(cur.clone());
            }
        }
        cur = found?;
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AF-P3-a: `--data-dir` flag (override) beats `ADDONS_FOREVER_DATA_DIR`,
    /// which beats the executable directory. Serialized: the env var is
    /// process-global state.
    #[test]
    fn data_dir_precedence_flag_beats_env() {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("fa-data-dir-prec-{}", std::process::id()));
        let env_dir = root.join("env");
        let flag_dir = root.join("flag");
        std::fs::create_dir_all(&env_dir).unwrap();
        std::env::set_var("ADDONS_FOREVER_DATA_DIR", &env_dir);
        // env var alone
        assert_eq!(data_dir().unwrap(), env_dir);
        // the flag wins over the env var
        assert_eq!(data_dir_with_override(Some(&flag_dir)).unwrap(), flag_dir);
        assert!(flag_dir.is_dir(), "the resolved dir is created");
        // and data_dir() keeps honoring the env var
        assert_eq!(data_dir().unwrap(), env_dir);
        std::env::remove_var("ADDONS_FOREVER_DATA_DIR");
        // with neither, the fallback is the executable's directory
        let exe_dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        assert_eq!(data_dir().unwrap(), exe_dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn version_key_saturates_overflowing_tokens() {
        // AF-IMP4 O-2: `token.parse::<u64>()` FAILS on a digit run longer than
        // u64, and the failed token was silently DROPPED - a positional shift,
        // so a version carrying an absurd component keyed as a SHORTER one and
        // collided with it. This feeds `pick_generic`, `file_rank` and the GUI
        // sort keys. The token must saturate IN PLACE.
        let huge = "9".repeat(21);
        assert_eq!(
            version_key(&format!("1.{huge}.2")),
            vec![1, u64::MAX, 2],
            "the overflowing token clamps at u64::MAX and keeps its POSITION"
        );
        assert_ne!(
            version_key("1.2"),
            version_key(&format!("1.{huge}.2")),
            "`1.<21 digits>.2` must never key as `1.2`"
        );
        // the boundary: 19 nines (and u64::MAX itself, 20 digits) fit, and
        // must NOT saturate
        let fits = "9".repeat(19);
        assert_eq!(
            version_key(&format!("1.{fits}.2")),
            vec![1, 9_999_999_999_999_999_999, 2],
            "a 19-digit token fits u64: no clamp"
        );
        assert_eq!(
            version_key(&format!("1.{}", u64::MAX)),
            vec![1, u64::MAX],
            "u64::MAX is the largest NON-saturating token"
        );
        assert_eq!(
            version_key("99999999999999999999"),
            vec![u64::MAX],
            "20 nines overflows u64 and clamps"
        );
        assert_eq!(
            version_key("9".repeat(40).as_str()),
            vec![u64::MAX],
            "a 40-digit run is ONE saturated token, not a dropped one"
        );
        // the documented non-numeric behavior is unchanged
        assert_eq!(version_key("1.60.1-beta.2"), vec![1, 60, 1, 2]);
        assert_eq!(version_key("v427.8"), vec![427, 8]);
        assert!(version_key("").is_empty(), "empty in, empty out");
    }

    /// AF-IMP4 I-1: the packed GUI sort key must rank EXACTLY like
    /// `version_cmp`, letter tags included (this is what the Installed and
    /// Available columns are ordered by).
    #[test]
    fn version_sort_key_agrees_with_version_cmp() {
        let corpus = [
            "1.0.0",
            "1.0.0b",
            "1.0.0c",
            "1.0.0d",
            "1.0.1",
            "1.0.10",
            "1.0",
            "v1.0.0",
            "ver1.0.0",
            "1.0.0-rc1",
            "1.0.0-beta2",
            "1.60.28-forever",
            "1.60.28",
            "2.0.0b-WOTLK",
            "2.0.0b",
            "OpenMap v0.8.13 (WoW Forever)",
            "v0.8.10",
            "0.8.13",
            "16001-45",
            "Attune-Forever-v16001-45.zip",
            "1.0.0c-forever",
            "OpenMap v0.8.13",
            "1.2.3.wotlk",
            "1.2.3",
            "1.0.0-beta-forever",
            "1",
            "v1.0",
            "WoW",
            "",
            // AF-PR3C: the owner's round-3 corpus classes
            "1.0.7 c",
            "1.0.7 d",
            "1.0.7c",
            "1.0.7",
            "12.0.0-beta1",
            "12.0.0",
            "11.9.3",
            "auxForever 0.10.1",
            "forever-0.8.2",
            "1.0.0-beta10",
            "1.0.0-beta9",
            "1.0.0-rc.2",
            "1.0.0-pr1",
            "1.0.0-build5",
        ];
        for a in corpus {
            for b in corpus {
                assert_eq!(
                    version_sort_key(a).cmp(&version_sort_key(b)),
                    version_cmp(a, b),
                    "the packed key must order {a:?} against {b:?} exactly like \
                     version_cmp: {:?}",
                    version_cmp(a, b)
                );
            }
        }
        // the packed form of the AF-IMP4 I-1 corpus (the tag is the lowercased
        // ASCII bytes, big-endian, so a numeric compare is a byte-wise
        // compare), in the fixed 18-slot layout AF-PR3C: 8 `(number, tag)`
        // core pairs + the release marker `(u64::MAX, u64::MAX)`
        assert_eq!(
            version_sort_key("1.0.0c"),
            vec![
                1,
                0,
                0,
                0,
                0,
                0x6300_0000_0000_0000,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                u64::MAX,
                u64::MAX
            ]
        );
        assert_eq!(version_sort_key("v1.0.0"), version_sort_key("1.0.0"));
        assert!(version_sort_key("1.0.0-rc") < version_sort_key("1.0.0-rc1"));
        // AF-PR3C: the prerelease keys BELOW the release (semver precedence),
        // the WoW letter suffix rides its core group's tag
        assert!(version_sort_key("1.0.0-rc1") < version_sort_key("1.0.0"));
        assert_eq!(version_sort_key("1.0.7 c"), version_sort_key("1.0.7c"));
        assert!(version_sort_key("1.0.7 d") > version_sort_key("1.0.7 c"));
        assert!(version_sort_key("1.0.0-beta1") < version_sort_key("1.0.0-beta10"));
        assert!(version_sort_key("1.0.0-beta10") < version_sort_key("1.0.0-rc1"));
    }

    #[test]
    fn version_keys() {
        assert!(version_is_newer("1.60.2", "1.60.1"));
        assert!(version_is_newer("1.61", "1.60.9"));
        assert!(!version_is_newer("1.6.0", "1.60.1"));
        assert!(version_is_newer("v1.5.1-forever", "1.5.0"));
        assert_eq!(version_key("v427.8"), vec![427, 8]);
        // multi-digit components compare numerically, not lexically
        assert!(version_is_newer("1.10.0", "1.9.9"));
        // letter suffixes order
        assert!(version_is_newer("1.0.0d", "1.0.0c"));
        assert!(version_is_newer("1.0.1", "1.0.0d"));
        assert!(version_is_newer("1.0.0c", "1.0.0"));
        assert!(!version_is_newer("1.0.0c", "1.0.0d"));
        assert_eq!(
            version_cmp("1.60.28-forever", "1.60.28"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            version_cmp("2.0.0b-WOTLK", "2.0.0b"),
            std::cmp::Ordering::Equal
        );
        // product-name prefixes and parenthesized client labels are the real
        // published version strings on GitHub/CurseForge (OpenMap report:
        // installed "v0.8.10" vs available "OpenMap v0.8.13 (WoW Forever)"
        // was judged OLDER by positional segment shift)
        assert!(version_is_newer("OpenMap v0.8.13 (WoW Forever)", "v0.8.10"));
        assert!(version_is_newer(
            "OpenMap v0.8.13 (WoW Forever)",
            "OpenMap v0.8.10 (WoW Forever)"
        ));
        assert_eq!(
            version_cmp("OpenMap v0.8.13 (WoW Forever)", "0.8.13"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            version_cmp("OpenMap v0.8.10 (WOTLK)", "OpenMap v0.8.10 (WoW Forever)"),
            std::cmp::Ordering::Equal,
            "client labels are identity"
        );
        // text qualifiers carry no ordering (file-name tails must not
        // fabricate updates on identical versions; 0.3.9 regression)
        assert_eq!(
            version_cmp("16001-45", "Attune-Forever-v16001-45.zip"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            version_cmp("1.0.12", "Posty_Foreverv1.0.12.zip"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            version_cmp("0.1.178", "MFO 0.1.178 - WoW Forever"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            version_cmp("4.0.22", "AutoCarrotForever-4.0.22.zip"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            version_cmp("1.0.0-beta", "1.0.0"),
            std::cmp::Ordering::Less,
            "AF-PR3C: a prerelease orders below the release of the same core"
        );
    }

    /// AF-PR3C: the owner's three round-3 cases as named fixtures — every
    /// one of them must read as NEWER (the update-detection acceptance set;
    /// `engine::update` re-tests the live behavior through the update rule).
    #[test]
    fn owner_round3_version_cases() {
        // AuctionMaster: 11.9.3 installed, 12.0.0-beta1 available — a
        // higher-major prerelease IS newer (a beta is an available update
        // for this audience).
        assert_eq!(
            version_cmp("11.9.3", "12.0.0-beta1"),
            std::cmp::Ordering::Less,
            "12.0.0-beta1 is an update over 11.9.3"
        );
        assert!(version_is_newer("12.0.0-beta1", "11.9.3"));
        // ...and prerelease precedence keeps its direction: the beta is NOT
        // an update over the RELEASE of the same core.
        assert!(!version_is_newer("12.0.0-beta1", "12.0.0"));
        assert_eq!(
            version_cmp("12.0.0-beta1", "12.0.0"),
            std::cmp::Ordering::Less
        );
        // auxForever: the version token is embedded in a prefixed string —
        // parse past the leading word, 0.8.2 < 0.10.1.
        assert_eq!(
            version_cmp("forever-0.8.2", "auxForever 0.10.1"),
            std::cmp::Ordering::Less,
            "auxForever 0.10.1 is an update over forever-0.8.2"
        );
        assert!(version_is_newer("auxForever 0.10.1", "forever-0.8.2"));
        // Dialogue UI: the WoW-style trailing ` letter` suffix is ordering
        // data — 1.0.7 c > 1.0.7, and d > c.
        assert_eq!(
            version_cmp("1.0.7 c", "1.0.7 d"),
            std::cmp::Ordering::Less,
            "1.0.7 d is an update over 1.0.7 c"
        );
        assert!(version_is_newer("1.0.7 d", "1.0.7 c"));
        assert!(version_is_newer("1.0.7 c", "1.0.7"));
        assert_eq!(
            version_cmp("1.0.7 c", "1.0.7c"),
            std::cmp::Ordering::Equal,
            "the spaced letter is the packed letter"
        );
        // the prerelease keyword classes order alpha < beta < rc, digits
        // numerically (beta2 < beta10)
        assert!(version_is_newer("1.0.0-beta10", "1.0.0-beta2"));
        assert!(version_is_newer("1.0.0-rc1", "1.0.0-beta9"));
        assert!(version_is_newer("1.0.0-beta1", "1.0.0-alpha1"));
        assert!(version_is_newer("1.0.0-rc2", "1.0.0-rc1"));
        assert!(version_is_newer("1.0.0", "1.0.0-rc1"));
    }

    /// AF-FIX V-1: a digit-bearing qualifier (`build5`, a git-describe
    /// `2-g6eb1eac`) must NOT expose its digits as ordering data: text after
    /// a number carries no ordering information, so `1.0.0-build5` is not
    /// "newer" than `1.0.0` (the old code stripped the leading letters of a
    /// text segment and promoted the trailing digits, surfacing build tags and
    /// git-describe strings as stable updates).
    ///
    /// AF-PR3C narrowed this rule: the recognized prerelease keywords
    /// (`alpha`, `beta`, `rc`/`pr`) ARE ordering data — a prerelease orders
    /// BELOW the release of the same core (see `owner_round3_version_cases`).
    /// The free-text qualifier classes stay identity.
    ///
    /// NB: the original QA paste-in asserted `version_cmp("1.0.0", "1.0.0-rc1")
    /// == Greater` alongside `version_cmp("1.0.0-rc1", "1.0.0") == Equal`; the
    /// two are contradictory under the antisymmetry law the comparator must
    /// satisfy (see `version_cmp_is_a_total_preorder`). "Carries no ordering"
    /// means Equal in both directions, which is what the green corpus
    /// requires (`1.60.28 == 1.60.28-forever`).
    #[test]
    fn digit_qualifier_suffixes_carry_no_ordering() {
        for q in ["build5", "2-g6eb1eac", "dev3", "nightly7", "snapshot1"] {
            assert_eq!(
                version_cmp(&format!("1.0.0-{q}"), "1.0.0"),
                std::cmp::Ordering::Equal,
                "documented rule: text after a number carries no ordering"
            );
            assert_eq!(
                version_cmp("1.0.0", &format!("1.0.0-{q}")),
                std::cmp::Ordering::Equal,
                "the qualifier carries no ordering, so neither side supersedes the other"
            );
        }
        // git-describe example from the plan
        assert_eq!(
            version_cmp("1.60.28-2-g6eb1eac", "1.60.28"),
            std::cmp::Ordering::Equal,
            "git-describe counts are not ordering data"
        );
        assert_eq!(
            version_cmp("1.60.28", "1.60.28-2-g6eb1eac"),
            std::cmp::Ordering::Equal
        );
    }

    /// The comparator must stay a total preorder (reflexive, antisymmetric,
    /// transitive) over the whole published-name corpus - including every
    /// qualifier class the regression corpus exercises (AF-FIX V-1 added the
    /// digit-bearing qualifiers, `_`/`+` boundaries, and git-describe strings
    /// as permanent members of the corpus).
    #[test]
    fn version_cmp_is_a_total_preorder() {
        const CORPUS: [&str; 42] = [
            "1.0.0",
            "1.0.0-beta",
            "1.0.0-rc1",
            "1.0.0-beta2",
            "1.0.0-alpha1",
            "1.0.0-dev3",
            "1.0.0-build5",
            "1.0.0_rc1",
            "1.0.0+build5",
            "1.0.0-2-g6eb1eac",
            "1.0.0c",
            "1.0.0d",
            "1.0.1",
            "1.0.12",
            "1.9.9",
            "1.10.0",
            "1.60.28",
            "1.60.28-forever",
            "1.60.28-2-g6eb1eac",
            "2.0.0b",
            "2.0.0b-WOTLK",
            "16001",
            "16001-45",
            "Attune-Forever-v16001-45.zip",
            "Posty_Foreverv1.0.12.zip",
            "0.1.178",
            "MFO 0.1.178 - WoW Forever",
            "4.0.22",
            "AutoCarrotForever-4.0.22.zip",
            "v0.8.10",
            "0.8.13",
            "OpenMap v0.8.13 (WoW Forever)",
            "v427.8",
            "427.8",
            // AF-PR3C: the owner's round-3 classes in the permanent corpus
            "11.9.3",
            "12.0.0-beta1",
            "12.0.0",
            "forever-0.8.2",
            "auxForever 0.10.1",
            "1.0.7 c",
            "1.0.7 d",
            "1.0.7",
        ];
        let o = |x: std::cmp::Ordering| match x {
            std::cmp::Ordering::Less => -1i8,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
        for a in CORPUS {
            assert_eq!(
                version_cmp(a, a),
                std::cmp::Ordering::Equal,
                "reflexive: {a}"
            );
        }
        for a in CORPUS {
            for b in CORPUS {
                let ab = version_cmp(a, b);
                assert_eq!(ab, version_cmp(b, a).reverse(), "antisymmetry: {a} vs {b}");
                assert_eq!(
                    version_is_newer(a, b),
                    ab == std::cmp::Ordering::Greater,
                    "version_is_newer agrees with version_cmp: {a} vs {b}"
                );
                let ab = o(ab);
                for c in CORPUS {
                    let bc = o(version_cmp(b, c));
                    let ac = o(version_cmp(a, c));
                    if ab <= 0 && bc <= 0 {
                        assert!(ac <= 0, "transitivity: {a} <= {b} <= {c}");
                    }
                    if ab >= 0 && bc >= 0 {
                        assert!(ac >= 0, "transitivity: {a} >= {b} >= {c}");
                    }
                    if ab == 0 && bc == 0 {
                        assert_eq!(ac, 0, "equality is transitive: {a} == {b} == {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn write_atomic_concurrent_writers_never_share_a_tmp() {
        // AF-IMP-1 regression: many writers on one path. With a shared tmp
        // name a rename can pick up a half-written sibling; here every save is
        // a complete document and no tmp file is left behind.
        let dir = std::env::temp_dir().join("fa-write-atomic-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("addons-forever.ini");
        let mut handles = Vec::new();
        for i in 0..12u8 {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..40 {
                    let body = format!("[ui]\nmarker = {i}\n{}\n", "x".repeat(20_000));
                    write_atomic(&p, body.as_bytes()).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let final_text = std::fs::read_to_string(&path).unwrap();
        assert!(
            final_text.contains("marker = "),
            "complete document: {final_text}"
        );
        let marker: String = final_text
            .lines()
            .find_map(|l| l.strip_prefix("marker = "))
            .unwrap()
            .to_string();
        assert!(
            (0..12).contains(&marker.parse::<u8>().expect("marker is a writer id")),
            "one writer's doc: {final_text}"
        );
        assert!(
            final_text.contains(&"x".repeat(20_000)),
            "payload intact (no half-written rename)"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "tmp files leaked: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_leaves_no_tmp_litter_when_rename_fails() {
        // AF-IMP-2: a failed write (here: rename onto a non-empty directory)
        // removes its unique tmp file, so crashes/collisions cannot pile up
        // `.tmp` litter in the data dir.
        let dir = std::env::temp_dir().join("fa-write-atomic-fail-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("addons-forever.ini");
        std::fs::create_dir_all(&path).unwrap(); // dest is a non-empty dir
        std::fs::write(path.join("keep"), b"x").unwrap();
        assert!(write_atomic(&path, b"[ui]\n").is_err(), "rename must fail");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "tmp files leaked: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_case_insensitive() {
        let dir = std::env::temp_dir().join("fa-lookup-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Locales")).unwrap();
        std::fs::write(dir.join("Locales").join("enUS.lua"), b"x").unwrap();
        std::fs::write(dir.join("Core.lua"), b"x").unwrap();
        assert!(lookup_ci(&dir, "core.lua").is_some());
        assert!(lookup_ci(&dir, "Locales/enus.lua").is_some());
        assert!(lookup_ci(&dir, "Locales\\enUS.lua").is_some());
        assert!(lookup_ci(&dir, "missing.lua").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
