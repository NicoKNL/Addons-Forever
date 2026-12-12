//! Provider registry: builds all providers, routes by kind.
//! Individual providers live in sibling modules.

pub mod curse;
pub mod github;
pub mod hub;
pub mod mmoui;
pub mod tukui;
pub mod zip;

use futures::stream::StreamExt;

use crate::error::Result;
use crate::types::{AppCtx, Provider, ProviderKind};

/// AF-PERF-c: in-flight per-id `meta()` requests per provider. The same bound
/// as the concurrent provider walk in `engine::scan::scan_concurrent`.
pub(crate) const META_CONCURRENCY: usize = 4;

/// Fan a per-id `meta()` loop out with bounded concurrency: at most
/// `META_CONCURRENCY` ids in flight (`buffer_unordered`, the `scan_concurrent`
/// pattern), results in the input order (per-id error isolation: `f` returns
/// `Ok(None)` for an id it skips, and the first hard error aborts the batch,
/// exactly as the serial loops' early `return Err(e)` did).
pub(crate) async fn fanout_ids<T, F, Fut>(ids: &[String], f: F) -> Vec<Result<T>>
where
    F: Fn(String) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<T>> + Send,
    T: Send + 'static,
{
    let f = &f;
    let futs = ids.iter().cloned().enumerate().map(|(i, id)| async move {
        let r = f(id).await;
        (i, r)
    });
    let mut done: Vec<(usize, Result<T>)> = futures::stream::iter(futs)
        .buffer_unordered(META_CONCURRENCY)
        .collect()
        .await;
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// All providers, constructed once per app context.
pub struct Registry {
    pub curse: curse::CurseProvider,
    pub github: github::GitHubProvider,
    pub tukui: tukui::TukuiProvider,
    pub mmoui: mmoui::MmouiProvider,
    pub hub: hub::HubProvider,
    pub zip: zip::ZipProvider,
}

impl Registry {
    pub fn new(_ctx: &AppCtx) -> Self {
        Registry {
            curse: curse::CurseProvider::new(),
            github: github::GitHubProvider::new(),
            tukui: tukui::TukuiProvider::new(),
            mmoui: mmoui::MmouiProvider::new(),
            hub: hub::HubProvider::new(),
            zip: zip::ZipProvider::new(),
        }
    }

    pub fn get(&self, kind: ProviderKind) -> &dyn Provider {
        match kind {
            ProviderKind::Curse => &self.curse,
            ProviderKind::GitHub => &self.github,
            ProviderKind::Tukui => &self.tukui,
            ProviderKind::WowInterface => &self.mmoui,
            ProviderKind::WowUpHub => &self.hub,
            ProviderKind::Zip => &self.zip,
        }
    }

    /// Providers in scan/claim order.
    pub fn scan_order() -> [ProviderKind; 5] {
        [
            ProviderKind::Curse,
            ProviderKind::Tukui,
            ProviderKind::WowInterface,
            ProviderKind::GitHub,
            ProviderKind::WowUpHub,
        ]
    }
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// AF-PERF-c: the per-id `meta()` fan-out keeps at most
    /// [`META_CONCURRENCY`] ids in flight.
    #[tokio::test]
    async fn fanout_caps_in_flight_at_four() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let ids: Vec<String> = (0..11).map(|i| i.to_string()).collect();
        let results = fanout_ids(&ids, |id| {
            let in_flight = in_flight.clone();
            let peak = peak.clone();
            async move {
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok::<_, crate::error::Error>(id)
            }
        })
        .await;
        assert!(peak.load(Ordering::SeqCst) <= META_CONCURRENCY);
        assert_eq!(results.len(), 11);
        assert!(results.iter().all(|r| r.is_ok()));
    }

    /// Fan-out preserves the input order and, for the pure part, is identical
    /// to the serial loop it replaced.
    #[tokio::test]
    async fn fanout_preserves_input_order() {
        let ids: Vec<String> = (0..9).map(|i| format!("id{i}")).collect();
        let results = fanout_ids(&ids, |id| async move {
            // jitter the completion order: the merge must re-sort by index
            let n = id[2..].parse::<u64>().unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(9 - n)).await;
            Ok::<_, crate::error::Error>(id.to_uppercase())
        })
        .await;
        let got: Vec<String> = results.into_iter().map(|r| r.unwrap()).collect();
        let want: Vec<String> = ids.iter().map(|i| i.to_uppercase()).collect();
        assert_eq!(got, want);
    }

    /// Per-id isolation: one id's hard error lands in its own slot (the batch
    /// completes, the caller propagates it in id order), the others succeed.
    #[tokio::test]
    async fn fanout_isolates_per_id_failures() {
        let ids: Vec<String> = (0..7).map(|i| i.to_string()).collect();
        let ran = Arc::new(AtomicUsize::new(0));
        let results = fanout_ids(&ids, {
            let ran = ran.clone();
            move |id| {
                let ran = ran.clone();
                async move {
                    ran.fetch_add(1, Ordering::SeqCst);
                    if id == "3" {
                        Err(crate::error::Error::provider("t", "boom"))
                    } else {
                        Ok(id)
                    }
                }
            }
        })
        .await;
        assert_eq!(ran.load(Ordering::SeqCst), 7, "every id is attempted");
        let errs: Vec<usize> = results
            .iter()
            .enumerate()
            .filter(|(_, r)| r.is_err())
            .map(|(i, _)| i)
            .collect();
        assert_eq!(errs, vec![3], "the failure stays on its own id");
        for (i, r) in results.iter().enumerate() {
            if i != 3 {
                assert_eq!(r.as_ref().unwrap(), &i.to_string());
            }
        }
    }
}
