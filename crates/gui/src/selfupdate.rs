//! App self-update from the project's GitHub Releases (zip asset
//! `addons-forever-<target>.zip`). Windows-only swap (rename self + replace);
//! other platforms report and exit. No telemetry: one release-API call.
//!
//! AF-IMP-1: the payload swap verifies the GitHub-published SHA256 asset
//! digest before anything is extracted. The release lookup (`check`) runs on
//! the allowlisted `net.rs` stack; the Windows download/swap runs on
//! self_update's own HTTPS stack, whose hosts (`api.github.com`, the GitHub
//! asset CDN) are members of the same allowlist.

use addons_forever_core::net;
use addons_forever_core::types::AppCtx;
use addons_forever_core::util::version_cmp;

/// The digest of a release asset, as published by the GitHub API
/// (`assets[].digest`, `sha256:<hex>`).
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq)]
pub struct AssetDigest {
    pub algorithm: String,
    pub hex: String,
}

/// Parse a GitHub asset digest `algorithm:hex`. Only sha256 is accepted (the
/// asset-swap gate); anything else is None so callers fail closed.
#[cfg(any(windows, test))]
pub fn parse_asset_digest(raw: &str) -> Option<AssetDigest> {
    let (alg, hex) = raw.trim().split_once(':')?;
    if !alg.eq_ignore_ascii_case("sha256") {
        return None;
    }
    let hex = hex.trim().to_ascii_lowercase();
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(AssetDigest {
            algorithm: "sha256".into(),
            hex,
        })
    } else {
        None
    }
}

/// SHA-256 hex of a byte string (the algorithm GitHub publishes and the swap
/// gate verifies).
#[cfg(test)]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Query the release feed; `Some(version)` when it is newer than this build.
/// One API call, no download. Allowlisted API (api.github.com via net.rs).
pub async fn check(ctx: &AppCtx, repo: &str) -> Result<Option<String>, String> {
    Ok(release_info(ctx, repo).await?.into_newer())
}

/// AF-P3-a: the parsed `releases/latest` record (current release version +
/// assets). One API call, no download. The CLI `selfupdate check` reports the
/// feed version even when it is not newer than this build.
pub async fn release_info(ctx: &AppCtx, repo: &str) -> Result<ReleaseInfo, String> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or("update repo must be `owner/name`")?;
    let url = format!("https://api.github.com/repos/{owner}/{name}/releases/latest");
    let v: serde_json::Value = net::get_json(&ctx.http, &url, &[])
        .await
        .map_err(|e| e.to_string())?;
    parse_release(&v)
}

/// A newer release with the asset to download and its required digest.
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq)]
pub struct AssetPlan {
    pub version: String,
    pub asset_name: String,
    pub sha256: String,
}

/// Parsed `releases/latest` metadata (pure: offline-testable).
pub struct ReleaseInfo {
    pub version: String,
    // consumed by the asset planner (`plan_asset`); the plain `check` path
    // only needs the version
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub assets: Vec<(String, Option<String>)>,
}

pub fn parse_release(v: &serde_json::Value) -> Result<ReleaseInfo, String> {
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or("release feed returned no tag_name")?;
    let version = tag.trim().trim_start_matches('v').to_string();
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    let name = a.get("name")?.as_str()?.to_string();
                    let digest = a.get("digest").and_then(|d| d.as_str()).map(str::to_string);
                    Some((name, digest))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ReleaseInfo { version, assets })
}

impl ReleaseInfo {
    fn into_newer(self) -> Option<String> {
        match version_cmp(&self.version, env!("CARGO_PKG_VERSION")) {
            std::cmp::Ordering::Greater => Some(self.version),
            _ => None,
        }
    }
}

/// Select the release asset for `target` (e.g. `x86_64-pc-windows-gnu`) and
/// require a GitHub-published SHA256 digest: AF-IMP-1, HTTPS alone is not
/// payload integrity. Fail-closed: no matching asset, no digest, or a digest
/// that is not a sha256 hex → `Err` (AF-IMP-2 note: publishing a `SHA256SUMS`
/// asset in CI adds a second, self-hosted source for the same gate).
#[cfg(any(windows, test))]
pub fn plan_asset(rel: &ReleaseInfo, target: &str) -> Result<Option<AssetPlan>, String> {
    if version_cmp(&rel.version, env!("CARGO_PKG_VERSION")) != std::cmp::Ordering::Greater {
        return Ok(None);
    }
    Ok(Some(plan_asset_forced(rel, target)?))
}

/// The asset + required digest for `target`, ignoring version comparison.
#[cfg(any(windows, test))]
pub fn plan_asset_forced(rel: &ReleaseInfo, target: &str) -> Result<AssetPlan, String> {
    let (name, digest) = rel
        .assets
        .iter()
        .find(|(n, _)| {
            n.to_ascii_lowercase()
                .contains(&target.to_ascii_lowercase())
                && n.to_ascii_lowercase().ends_with(".zip")
        })
        .ok_or_else(|| format!("release {} has no asset for target {target}", rel.version))?;
    let raw = digest.as_deref().ok_or_else(|| {
        format!("asset {name} has no published digest; refusing an unverified update")
    })?;
    let d = parse_asset_digest(raw).ok_or_else(|| {
        format!("asset {name} digest `{raw}` is not a sha256 hex digest; refusing to install")
    })?;
    Ok(AssetPlan {
        version: rel.version.clone(),
        asset_name: name.clone(),
        sha256: d.hex,
    })
}

pub fn run(repo: &str) -> Result<String, String> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or("update repo must be `owner/name`")?;

    #[cfg(windows)]
    {
        use self_update::backends::github::{ReleaseList, Update};
        let target = self_update::get_target();
        // AF-IMP-1 pre-flight, on the release API metadata: the asset that
        // would be installed must exist for this target and must carry a
        // GitHub-published SHA256 digest. No digest -> refuse before a single
        // byte is downloaded.
        let rels = ReleaseList::configure()
            .repo_owner(owner)
            .repo_name(name)
            .build()
            .map_err(|e| e.to_string())?
            .fetch()
            .map_err(|e| e.to_string())?;
        let rel = rels.latest().ok_or("release feed lists no releases")?;
        let info = ReleaseInfo {
            version: rel.version().to_string(),
            assets: rel
                .assets()
                .iter()
                .map(|a| (a.name().to_string(), a.digest().map(str::to_string)))
                .collect(),
        };
        if plan_asset(&info, &target)?.is_none() {
            return Ok(format!(
                "Already up to date ({}).",
                env!("CARGO_PKG_VERSION")
            ));
        }
        let status = Update::configure()
            .repo_owner(owner)
            .repo_name(name)
            .target(target)
            .bin_name("addons-forever")
            .current_version(env!("CARGO_PKG_VERSION"))
            .no_confirm(true)
            .show_output(false)
            .show_download_progress(false)
            // AF-IMP-1: verify the GitHub-published SHA256 asset digest of the
            // downloaded archive before anything is extracted (the `checksums`
            // feature makes this gate on by default; stated explicitly so it
            // cannot be turned off by a feature reshuffle upstream).
            .verify_release_digest(true)
            .build()
            .map_err(|e| e.to_string())?
            .update()
            .map_err(|e| e.to_string())?;
        if status.is_updated() {
            Ok(format!(
                "Updated to {}. The new version starts on the next launch.",
                status.version()
            ))
        } else {
            Ok(format!(
                "Already up to date ({}).",
                env!("CARGO_PKG_VERSION")
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, name);
        Ok(
            "App self-update ships with the Windows build; on other platforms rebuild from source."
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn release_json(with_digest: bool) -> serde_json::Value {
        let digest = if with_digest {
            format!("\"digest\": \"sha256:{HELLO_SHA256}\",")
        } else {
            String::new()
        };
        serde_json::from_str(&format!(
            r#"{{
              "tag_name": "v9.9.9",
              "assets": [
                {{ "id": 1, "name": "addons-forever-9.9.9-x86_64-pc-windows-gnu.zip", {digest}
                   "browser_download_url": "https://github.com/o/r/releases/download/v9.9.9/x.zip" }},
                {{ "id": 2, "name": "addons-forever-9.9.9-x86_64-unknown-linux-gnu.tar.gz", {digest}
                   "browser_download_url": "https://github.com/o/r/releases/download/v9.9.9/y.tar.gz" }}
              ]
            }}"#
        ))
        .unwrap()
    }

    #[test]
    fn sha256_matches_known_digest() {
        assert_eq!(sha256_hex(b"hello"), HELLO_SHA256);
    }

    #[test]
    fn asset_digest_parsing() {
        let d = parse_asset_digest(&format!("sha256:{HELLO_SHA256}")).expect("valid");
        assert_eq!(d.hex, HELLO_SHA256);
        assert!(
            parse_asset_digest("sha256:DEADBEEF").is_none(),
            "not 64 hex chars"
        );
        assert!(
            parse_asset_digest("md5:d41d8cd98f00b204e9800998ecf8427e").is_none(),
            "not sha256"
        );
        assert!(parse_asset_digest("plain-hex-without-algorithm").is_none());
    }

    #[test]
    fn plan_requires_digest_fail_closed() {
        let rel = parse_release(&release_json(true)).unwrap();
        let plan = plan_asset(&rel, "x86_64-pc-windows-gnu")
            .unwrap()
            .expect("newer release");
        assert_eq!(plan.version, "9.9.9");
        assert_eq!(
            plan.asset_name,
            "addons-forever-9.9.9-x86_64-pc-windows-gnu.zip"
        );
        assert_eq!(plan.sha256, HELLO_SHA256);
        // the digest is the exact string self_update's gate parses (the crate
        // is a Windows-target dependency: the swap that uses it is Windows-only)
        #[cfg(windows)]
        self_update::Checksum::parse_digest(&format!("sha256:{}", plan.sha256))
            .expect("parses as Checksum");

        let rel = parse_release(&release_json(false)).unwrap();
        let err = plan_asset(&rel, "x86_64-pc-windows-gnu").unwrap_err();
        assert!(err.contains("no published digest"), "{err}");

        let mut json = release_json(true);
        json["assets"][0]["digest"] = serde_json::json!("md5:d41d8cd98f00b204e9800998ecf8427e");
        let rel = parse_release(&json).unwrap();
        let err = plan_asset(&rel, "x86_64-pc-windows-gnu").unwrap_err();
        assert!(err.contains("not a sha256"), "{err}");

        let rel = parse_release(&release_json(true)).unwrap();
        assert!(plan_asset(&rel, "plan9").unwrap_err().contains("no asset"));

        // a not-newer release plans nothing
        json = release_json(true);
        json["tag_name"] = serde_json::json!(env!("CARGO_PKG_VERSION"));
        let rel = parse_release(&json).unwrap();
        assert_eq!(plan_asset(&rel, "x86_64-pc-windows-gnu").unwrap(), None);
    }

    /// ARC-67: a release carrying both Windows zips (gnu + msvc) must select
    /// the asset matching the runtime target triple — the `contains` match in
    /// `plan_asset_forced` must not cross-match the sibling target.
    #[test]
    fn plan_asset_disambiguates_windows_gnu_and_msvc() {
        let json = serde_json::json!({
            "tag_name": "v9.9.9",
            "assets": [
                {
                    "id": 1,
                    "name": "addons-forever-9.9.9-x86_64-pc-windows-gnu.zip",
                    "digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
                    "browser_download_url": "https://github.com/o/r/releases/download/v9.9.9/gnu.zip"
                },
                {
                    "id": 2,
                    "name": "addons-forever-9.9.9-x86_64-pc-windows-msvc.zip",
                    "digest": "sha256:2222222222222222222222222222222222222222222222222222222222222222",
                    "browser_download_url": "https://github.com/o/r/releases/download/v9.9.9/msvc.zip"
                }
            ]
        });
        let rel = parse_release(&json).unwrap();

        let msvc = plan_asset(&rel, "x86_64-pc-windows-msvc")
            .unwrap()
            .expect("newer release");
        assert_eq!(
            msvc.asset_name,
            "addons-forever-9.9.9-x86_64-pc-windows-msvc.zip"
        );
        // digest requirements are unchanged: the msvc asset's published
        // sha256 is the plan's digest, and a missing digest fails closed.
        assert_eq!(msvc.sha256, "2".repeat(64));
        let mut no_digest = json.clone();
        no_digest["assets"][1]
            .as_object_mut()
            .unwrap()
            .remove("digest");
        let rel = parse_release(&no_digest).unwrap();
        let err = plan_asset(&rel, "x86_64-pc-windows-msvc").unwrap_err();
        assert!(err.contains("no published digest"), "{err}");

        let rel = parse_release(&json).unwrap();
        let gnu = plan_asset(&rel, "x86_64-pc-windows-gnu")
            .unwrap()
            .expect("newer release");
        assert_eq!(
            gnu.asset_name,
            "addons-forever-9.9.9-x86_64-pc-windows-gnu.zip"
        );
        assert_eq!(gnu.sha256, "1".repeat(64));
    }

    /// Live release-feed check (FA_LIVE=1 cargo test -- --include-ignored).
    #[test]
    #[ignore]
    fn check_live_feed() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let cfg = std::sync::Arc::new(addons_forever_core::config::AppConfig::default());
            let ctx = addons_forever_core::types::AppCtx::new(cfg, env!("CARGO_PKG_VERSION"));
            let r = check(&ctx, addons_forever_core::config::DEFAULT_UPDATE_REPO).await;
            assert!(r.is_ok(), "release feed: {:?}", r.err());
            // a repo without releases must fail, not hang
            let r = check(&ctx, "Yoremto/Addons-Forever-nonexistent-repo").await;
            assert!(r.is_err());
        });
    }
}
