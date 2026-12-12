//! Synthetic AddOns folders: the profiling / startup-performance fixture.
//!
//! AF-PERF Phase 0. The startup measurements (see `perf` in this crate and the
//! `startup_profile` tests in the GUI worker) need an AddOns folder that looks
//! like a heavily populated one: hundreds of addon folders, each with a TOC and
//! a realistic file set, so the local walk (TOC parse + fingerprint + size)
//! costs what it costs in the field, and so provider-side request counts scale
//! the way they do in the field.
//!
//! Nothing here touches the network, and nothing writes outside the directory
//! the caller passes in.

use std::path::Path;

/// Shape of one synthetic addon folder. The mix mirrors a real install: most
/// addons carry a TOC version, a share declares a provider id (which is what
/// drives per-provider request counts during a scan), and a few bundle
/// sub-folders.
#[derive(Clone, Debug)]
pub struct AddonSpec {
    pub folder: String,
    pub version: String,
    /// The provider id the TOC declares, written as the matching TOC claim
    /// line; `None` means no id (name-only matching).
    pub claim: Option<Claim>,
    pub files: usize,
    pub file_bytes: usize,
    /// Number of nested `Libs/<lib>` sub-folders (bundle-style addons).
    pub extra_folders: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claim {
    Curse(String),
    WowInterface(String),
    Tukui(String),
    Github { owner: String, repo: String },
}

/// Deterministic addon names, so two runs produce the same fixture.
pub fn addon_name(i: usize) -> String {
    const A: [&str; 20] = [
        "Advanced", "Bag", "Battle", "Cast", "Combat", "Data", "Detail", "Easy", "Enhanced",
        "Extra", "Fancy", "Font", "Gather", "Grid", "Item", "Lib", "Master", "My", "Omni", "Power",
    ];
    const B: [&str; 20] = [
        "Locks",
        "Mate",
        "Core",
        "Tracker",
        "Assistant",
        "Panel",
        "Bars",
        "Suite",
        "Tooltips",
        "Mapper",
        "Logger",
        "Bosses",
        "Skinner",
        "Roster",
        "Slicer",
        "Clock",
        "Guide",
        "Stats",
        "Frames",
        "Tweaks",
    ];
    format!("{}{}", A[i % A.len()], B[(i / A.len()) % B.len()])
}

/// Build `n` synthetic addon folders in `addons_dir`.
///
/// `seed` varies the mix; the distribution is stable for a given seed, so
/// baseline and post-fix runs measure the same fixture. Roughly 50% of the
/// folders declare Curse ids, 15% WoWInterface ids, 10% GitHub repos, 10%
/// Tukui ids, and the remaining 15% declare nothing (name-only matches, which
/// is the per-folder request pattern the WowUp Hub scan pays for).
pub fn write_addons_dir(addons_dir: &Path, n: usize, seed: u64) -> Vec<AddonSpec> {
    write_addons_dir_opts(addons_dir, n, seed, 0, 0)
}

/// Same fixture with the file payload pinned: `files == 0` /
/// `file_bytes == 0` keep the seeded sizes, larger values make every folder
/// heavier. The startup measurements use a heavy variant so the local walk is
/// long enough to observe event ordering, not just averages.
pub fn write_addons_dir_opts(
    addons_dir: &Path,
    n: usize,
    seed: u64,
    files: usize,
    file_bytes: usize,
) -> Vec<AddonSpec> {
    std::fs::create_dir_all(addons_dir).expect("create fixture dir");
    let mut h = seed;
    let mut rnd = move || {
        // xorshift64: deterministic, dependency-free
        h ^= h << 13;
        h ^= h >> 7;
        h ^= h << 17;
        h
    };
    let mut specs = Vec::with_capacity(n);
    for i in 0..n {
        let pick = rnd() % 100;
        // ~50% Curse ids, 15% WoWInterface ids, 10% GitHub repos, 10% Tukui
        // ids; the rest declare nothing and can only be claimed by the
        // name-based WowUp Hub search (one request per folder).
        let claim = match pick {
            0..=49 => Some(Claim::Curse(format!("{}", 200_000 + i))),
            50..=64 => Some(Claim::WowInterface(format!("{}", 5_000 + i))),
            65..=74 => Some(Claim::Github {
                owner: format!("addondev{}", i % 7),
                repo: addon_name(i).to_ascii_lowercase(),
            }),
            75..=84 => Some(Claim::Tukui(format!("{}", 1_000 + i))),
            _ => None,
        };
        let spec = AddonSpec {
            folder: addon_name(i),
            version: format!("1.60.{}{}", i % 90, (i / 90) % 10),
            claim,
            files: if files == 0 {
                3 + (rnd() % 10) as usize
            } else {
                files
            },
            file_bytes: if file_bytes == 0 {
                1_500 + (rnd() % 6_000) as usize
            } else {
                file_bytes
            },
            extra_folders: if (rnd() % 100) < 12 { 2 } else { 0 },
        };
        write_addon(addons_dir, &spec);
        specs.push(spec);
    }
    specs
}

fn write_addon(addons_dir: &Path, spec: &AddonSpec) {
    let dir = addons_dir.join(&spec.folder);
    std::fs::create_dir_all(&dir).expect("create addon folder");
    let mut toc = format!(
        "## Title: {}\n## Version: {}\n## Interface: 16001\n## Notes: Synthetic AF-PERF fixture addon.\n",
        spec.folder, spec.version
    );
    match spec.claim.as_ref() {
        Some(Claim::Curse(id)) => toc.push_str(&format!("## X-Curse-Project-ID: {id}\n")),
        Some(Claim::WowInterface(id)) => toc.push_str(&format!("## X-WoWI-ID: {id}\n")),
        Some(Claim::Tukui(id)) => toc.push_str(&format!("## X-Tukui-ProjectID: {id}\n")),
        Some(Claim::Github { owner, repo }) => {
            toc.push_str(&format!("## X-Source: https://github.com/{owner}/{repo}\n"))
        }
        None => {}
    }
    let mut body = String::new();
    for f in 0..spec.files {
        let name = format!("{}{}", spec.folder, f);
        body.push_str(&format!("{name}.lua\n"));
        let data: String = (0..spec.file_bytes)
            .map(|i| (b'a' + (i % 26) as u8) as char)
            .collect();
        std::fs::write(dir.join(format!("{name}.lua")), data).expect("write lua");
        std::fs::write(
            dir.join(format!("{name}.toc")),
            format!("## Title: {name}\n## Interface: 16001\n{name}.lua\n"),
        )
        .expect("write toc");
    }
    std::fs::write(
        dir.join(format!("{}.toc", spec.folder)),
        format!("{toc}{body}"),
    )
    .expect("write main toc");
    if spec.extra_folders > 0 {
        let libs = dir.join("Libs");
        std::fs::create_dir_all(&libs).expect("create libs");
        for l in 0..3 {
            let sub = libs.join(format!("LibStub{l}"));
            std::fs::create_dir_all(&sub).expect("create lib");
            std::fs::write(
                sub.join(format!("LibStub{l}.lua")),
                format!("-- synthetic library {l}\n"),
            )
            .expect("write lib");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_is_deterministic() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let sa = write_addons_dir(a.path(), 6, 7);
        let sb = write_addons_dir(b.path(), 6, 7);
        assert_eq!(
            sa.iter().map(|s| s.folder.clone()).collect::<Vec<_>>(),
            sb.iter().map(|s| s.folder.clone()).collect::<Vec<_>>()
        );
        for (x, y) in sa.iter().zip(&sb) {
            assert_eq!(x.version, y.version);
            assert_eq!(x.files, y.files);
            assert_eq!(x.folder, y.folder);
        }
    }

    #[test]
    fn fixture_writes_toc_with_claims() {
        let d = tempfile::tempdir().unwrap();
        let specs = write_addons_dir(d.path(), 30, 3);
        let mut curse = 0;
        for s in &specs {
            let raw =
                std::fs::read_to_string(d.path().join(&s.folder).join(format!("{}.toc", s.folder)))
                    .unwrap();
            if matches!(s.claim, Some(Claim::Curse(_))) {
                assert!(raw.contains("X-Curse-Project-ID"), "{raw}");
                curse += 1;
            }
            assert!(raw.contains("Interface: 16001"));
        }
        assert!(
            curse > 5,
            "fixture must exercise the curse claim path: {curse}"
        );
        assert_eq!(specs.len(), 30);
    }
}
