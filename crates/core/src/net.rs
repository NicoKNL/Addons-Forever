//! HTTP layer with the privacy guarantee baked in: every request URL's host must
//! be on the addon-provider allowlist (redirects included). No other outbound
//! traffic is possible through this module.

use std::sync::Once;
use std::time::Duration;

use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

/// The complete set of hosts the app will ever talk to, plus "zip URL" installs
/// which are user-added per addon (checked at call site, not here).
pub const ALLOWED_HOSTS: &[&str] = &[
    "api.curseforge.com",
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
    "api.github.com",
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "raw.githubusercontent.com",
    "media.githubusercontent.com",
    "api.tukui.org",
    "downloads.tukui.org",
    "api.mmoui.com",
    "cdn.wowinterface.com",
    "hub.wowup.io",
    "addons.wago.io",
];

pub fn host_allowed(url: &str) -> bool {
    let Some(host) = https_host(url) else {
        return false;
    };
    ALLOWED_HOSTS.iter().any(|h| host == *h)
}

fn https_host(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

static AUTHORIZED_HOSTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// Authorize a user-added host (zip URL installs) for the process lifetime,
/// including for redirects. The user typing the URL is the authorization;
/// requests for provider traffic never widen this set.
pub fn authorize_host(host: &str) {
    let set = AUTHORIZED_HOSTS.get_or_init(Default::default);
    if let Ok(mut s) = set.lock() {
        s.insert(host.trim_end_matches('.').to_ascii_lowercase());
    }
}

fn host_authorized(host: &str) -> bool {
    AUTHORIZED_HOSTS
        .get()
        .and_then(|s| s.lock().ok().map(|s| s.contains(host)))
        .unwrap_or(false)
}

/// Allowlist plus per-process user authorizations (zip installs).
fn host_allowed_ext(url: &str) -> bool {
    match https_host(url) {
        Some(h) => ALLOWED_HOSTS.iter().any(|a| *a == h) || host_authorized(&h),
        None => false,
    }
}

/// Enforce the allowlist for provider traffic. `extra_hosts` carries the
/// user-added hosts (zip URL installs), which are checked case-insensitively.
pub fn ensure_allowed(url: &str, extra_hosts: &[String]) -> Result<()> {
    if host_allowed(url) {
        return Ok(());
    }
    if !extra_hosts.is_empty() {
        if let Ok(parsed) = reqwest::Url::parse(url) {
            if parsed.scheme() == "https" {
                if let Some(host) = parsed.host_str() {
                    if extra_hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
                        return Ok(());
                    }
                }
            }
        }
    }
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| url.to_string());
    Err(Error::Blocked { host })
}

static CRYPTO_INIT: Once = Once::new();

/// reqwest is built `rustls-no-provider` for a slim, portable dep tree (ring
/// works on Windows GNU cross builds; aws-lc-rs does not) — install ring here.
fn init_crypto() {
    CRYPTO_INIT.call_once(|| {
        rustls::crypto::ring::default_provider()
            .install_default()
            .expect("install rustls ring provider");
    });
}

pub fn build_client(user_agent: &str) -> reqwest::Client {
    init_crypto();
    reqwest::Client::builder()
        .user_agent(user_agent.to_string())
        .timeout(Duration::from_secs(600))
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            // privacy: never follow a redirect off the allowlist
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            if host_allowed_ext(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .expect("build http client")
}

/// GET and parse JSON with the allowlist enforced.
pub async fn get_json<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<T> {
    ensure_allowed(url, &[])?;
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(300).collect();
        return Err(Error::provider(
            "http",
            format!("GET {url} -> {status}: {snippet}"),
        ));
    }
    Ok(resp.json::<T>().await?)
}

/// Stream a download to `dest` with progress callbacks (bytes, total),
/// returning the number of bytes written.
/// `max_bytes`, when set, is enforced while streaming: the transfer aborts as
/// soon as more than that many bytes have been received, so the cap is a real
/// bound and not a post-hoc check.
/// AF-IMP-2: chunks are appended to `dest` as they arrive; the old code
/// buffered the whole body in RAM and *then* wrote the same bytes to disk, so
/// a large archive cost its full size twice and left a second copy path. An
/// aborted transfer removes its partial file.
pub async fn download_to(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    dest: &std::path::Path,
    extra_hosts: &[String],
    max_bytes: Option<u64>,
    on_progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Result<u64> {
    ensure_allowed(url, extra_hosts)?;
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(Error::provider("http", format!("GET {url} -> {status}")));
    }
    let total = resp.content_length();
    if let (Some(cap), Some(t)) = (max_bytes, total) {
        if t > cap {
            return Err(Error::provider(
                "http",
                format!("{url}: content length {t} exceeds the {cap} byte cap"),
            ));
        }
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(dest).await?;
    let stream = resp.bytes_stream();
    use futures::StreamExt;
    let mut last_report = std::time::Instant::now();
    let mut written: u64 = 0;
    futures::pin_mut!(stream);
    let streamed: Result<()> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            written += chunk.len() as u64;
            if let Some(cap) = max_bytes {
                if written > cap {
                    return Err(Error::provider(
                        "http",
                        format!("{url}: exceeded the {cap} byte cap during transfer"),
                    ));
                }
            }
            file.write_all(&chunk).await?;
            if last_report.elapsed() >= Duration::from_millis(200) {
                on_progress(written, total);
                last_report = std::time::Instant::now();
            }
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    if let Err(e) = streamed {
        let _ = tokio::fs::remove_file(dest).await;
        return Err(e);
    }
    on_progress(written, total);
    Ok(written)
}

/// The image-only fetch path for real project artwork (the user-enabled
/// `network.load_project_icons` setting). Deliberately SEPARATE from the
/// provider/download permissions above:
/// - a distinct narrow allowlist (exact host + provider path shape),
/// - no redirects, short connect/total deadlines, no credentials/headers
///   beyond the app user agent,
/// - a hard streamed byte cap.
///
/// Adding a host here does NOT widen `ensure_allowed` (proven in tests).
pub const IMAGE_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Image-only host allowlist: exact hosts, each bound to a provider key whose
/// metadata supplies the URL. The path shape is checked by
/// `crate::icons::provider_image_allowed` at request build time.
pub const IMAGE_HOSTS: &[&str] = &["media.forgecdn.net", "storage.tukui.org", "hub.wowup.io"];

pub fn image_host_allowed(url: &str) -> bool {
    let Some(host) = https_host(url) else {
        return false;
    };
    IMAGE_HOSTS.iter().any(|h| *h == host)
}

/// The credential-free image client: 3 s connect, 8 s total, redirects off.
pub fn build_image_client(user_agent: &str) -> reqwest::Client {
    init_crypto();
    reqwest::Client::builder()
        .user_agent(user_agent.to_string())
        .timeout(Duration::from_secs(8))
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("build image client")
}

/// GET one tiny image. `provider` selects the path policy; the byte budget
/// stops the stream the moment it is overrun. Returns nothing on a redirect,
/// a non-success status, a non-image content type, or a wrong byte signature.
pub async fn get_image(client: &reqwest::Client, provider: &str, url: &str) -> Result<Vec<u8>> {
    if !image_host_allowed(url) || !crate::icons::provider_image_allowed(provider, url) {
        return Err(Error::Blocked {
            host: reqwest::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_string()))
                .unwrap_or_else(|| url.to_string()),
        });
    }
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        return Err(Error::provider(
            "image",
            format!("GET {url} -> {}", resp.status()),
        ));
    }
    if let Some(ct) = resp.headers().get(reqwest::header::CONTENT_TYPE) {
        let ct = ct.to_str().unwrap_or("");
        if !(ct.starts_with("image/") || ct.eq_ignore_ascii_case("application/octet-stream")) {
            return Err(Error::provider(
                "image",
                format!("{url}: not an image ({ct})"),
            ));
        }
    }
    if let Some(len) = resp.content_length() {
        if len > IMAGE_MAX_BYTES {
            return Err(Error::provider(
                "image",
                format!("{url}: {len} bytes exceeds the image cap"),
            ));
        }
    }
    use futures::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if body.len() + chunk.len() > IMAGE_MAX_BYTES as usize {
            return Err(Error::provider(
                "image",
                format!("{url}: exceeded the image cap"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    // the byte signature must match an accepted raster (content-type can lie)
    let ok = body.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        || body.starts_with(b"\xff\xd8")
        || body.starts_with(b"GIF8");
    if !ok {
        return Err(Error::provider(
            "image",
            format!("{url}: unrecognised byte signature"),
        ));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_hosts_stay_out_of_the_general_allowlist() {
        // the Project-Icons contract, proven the other way round: an
        // image-only host is REFUSED by the general downloader...
        assert!(image_host_allowed(
            "https://media.forgecdn.net/avatars/1/2/3.png"
        ));
        assert!(image_host_allowed("https://storage.tukui.org/ElvUI.jpg"));
        assert!(ensure_allowed("https://media.forgecdn.net/avatars/1/2/3.png", &[]).is_err());
        assert!(ensure_allowed("https://storage.tukui.org/ElvUI.jpg", &[]).is_err());
        // ...while hub.wowup.io (shared API host) still needs the IMAGE path
        // policy in icons::provider_image_allowed, not just host membership.
        assert!(image_host_allowed("https://hub.wowup.io/img/addons/x.png"));
        // the shared hub API host passes the HOST gate, but the image path
        // policy still refuses non-/img/ URLs (the actual request check in
        // get_image runs BOTH gates)
        assert!(crate::icons::provider_image_allowed(
            "hub",
            "https://hub.wowup.io/img/addons/x.png"
        ));
        assert!(!crate::icons::provider_image_allowed(
            "hub",
            "https://hub.wowup.io/api/addons"
        ));
        assert!(!image_host_allowed("https://media.forgecdn.net.evil/x.png"));
        assert!(!image_host_allowed(
            "http://media.forgecdn.net/avatars/x.png"
        ));
    }

    #[test]
    fn allowlist() {
        assert!(host_allowed("https://api.curseforge.com/v1/mods/1"));
        assert!(host_allowed(
            "https://edge.forgecdn.net/files/9299/959/x.zip"
        ));
        assert!(host_allowed("https://api.github.com/repos/a/b"));
        assert!(!host_allowed("https://evil.com/x"));
        assert!(!host_allowed("http://api.curseforge.com/v1")); // no plaintext
        assert!(!host_allowed("https://sub.api.github.com.evil.net/"));
        assert!(ensure_allowed("https://evil.com/x.zip", &["evil.com".into()]).is_ok());
        assert!(ensure_allowed("https://evil.com/x.zip", &[]).is_err());
    }
}
