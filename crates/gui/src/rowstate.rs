//! AF-UX3b spec 5: the per-row state vocabulary.
//!
//! One status badge per addon row, persistent across frames and window
//! resizes (unlike the old 8s toast, which vanished mid-operation):
//!
//! - `Running`  - scan / download / install progress for this addon
//!   (fed by `Ev::ScanProgress` / `Ev::InstallProgress`).
//! - `Done`     - the last operation on this row succeeded; the badge
//!   auto-dismisses after [`DONE_TTL_SECS`] of simulated time.
//! - `Failed`   - the last operation on this row failed. The badge does NOT
//!   self-dismiss: it survives `DONE_TTL_SECS`, 8s, and arbitrarily long
//!   idle time. It persists until the user acknowledges it from the row's
//!   trace window, or a new operation on the same row replaces it (a
//!   retry in flight, then Done/Failed again).
//!
//! All times are seconds on a monotonic clock owned by `AppGui`
//! (`AppGui::now_f`), so the time rules are testable by simulation.
//!
//! The trace: the log lines relevant to one addon, extracted from the
//! in-memory log ring by [`addon_trace`] (key, addon name, folder names -
//! case-insensitive substring match).

use std::collections::BTreeMap;

/// A Done badge fades out this many seconds after the success (spec 5:
/// the 8s self-dismissing behavior is the right one for successes; it is
/// explicitly NOT applied to failures).
pub const DONE_TTL_SECS: f64 = 8.0;

/// Status of one addon row.
#[derive(Clone, Debug, PartialEq)]
pub enum RowStatus {
    Running {
        phase: String,
        frac: f32,
    },
    Done {
        text: String,
        at: f64,
    },
    Failed {
        text: String,
        at: f64,
        acknowledged: bool,
    },
}

impl RowStatus {
    pub fn is_failure(&self) -> bool {
        matches!(self, RowStatus::Failed { .. })
    }
}

/// key -> row status. Drained by the app's event handler; rendered by the
/// Add-ons tab.
#[derive(Clone, Debug, Default)]
pub struct RowStates {
    map: BTreeMap<String, RowStatus>,
}

impl RowStates {
    /// A scan/update/download is in flight for this row. Replaces any
    /// previous status, including an unacknowledged failure: a running
    /// retry is the clearest possible "handled".
    pub fn running(&mut self, key: &str, phase: impl Into<String>, frac: f32) {
        self.map.insert(
            key.to_string(),
            RowStatus::Running {
                phase: phase.into(),
                frac: frac.clamp(0.0, 1.0),
            },
        );
    }

    /// Success: badge shows for [`DONE_TTL_SECS`], then auto-dismisses.
    pub fn done(&mut self, key: &str, text: impl Into<String>, now: f64) {
        self.map.insert(
            key.to_string(),
            RowStatus::Done {
                text: text.into(),
                at: now,
            },
        );
    }

    /// Failure: badge persists until acknowledged (see the module docs).
    pub fn failed(&mut self, key: &str, text: impl Into<String>, now: f64) {
        self.map.insert(
            key.to_string(),
            RowStatus::Failed {
                text: text.into(),
                at: now,
                acknowledged: false,
            },
        );
    }

    /// The user acknowledged a row's failure from its trace window.
    pub fn acknowledge(&mut self, key: &str) {
        if let Some(RowStatus::Failed { acknowledged, .. }) = self.map.get_mut(key) {
            *acknowledged = true;
        }
    }

    pub fn get(&self, key: &str) -> Option<&RowStatus> {
        self.map.get(key)
    }

    /// Number of unacknowledged failures (drives the tab-level summary).
    pub fn unacknowledged_failures(&self) -> usize {
        self.map
            .values()
            .filter(|s| {
                s.is_failure()
                    && !matches!(
                        s,
                        RowStatus::Failed {
                            acknowledged: true,
                            ..
                        }
                    )
            })
            .count()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Remove Done badges older than the TTL. Failures persist: this sweep
    /// never drops a `Failed`, no matter how old (the spec's central rule).
    pub fn sweep(&mut self, now: f64) {
        self.map
            .retain(|_, s| !matches!(s, RowStatus::Done { at, .. } if now - *at >= DONE_TTL_SECS));
    }

    /// Drop running rows whose phase starts with `prefix` (the scan phase
    /// ends with ScanDone; downloads keep running).
    pub fn clear_running_with_phase_prefix(&mut self, prefix: &str) {
        self.map.retain(
            |_, s| !matches!(s, RowStatus::Running { phase, .. } if phase.starts_with(prefix)),
        );
    }

    /// The badge to render for a row at time `now`: `None` when there is
    /// nothing to show (no status, or a Done badge past its TTL). A
    /// `Failed` badge is returned at any age - it never self-dismisses
    /// ([`failure_badge_shown`] is the spec rule and it is always true for
    /// a monotonic clock).
    pub fn badge(&self, key: &str, now: f64) -> Option<&RowStatus> {
        match self.map.get(key) {
            Some(RowStatus::Done { at, .. }) if now - *at >= DONE_TTL_SECS => None,
            Some(RowStatus::Failed { at, .. }) if !failure_badge_shown(*at, now) => None,
            Some(s) => Some(s),
            None => None,
        }
    }
}

/// True while a failure badge must be visible: it is `true` past the 8s
/// toast horizon and stays true until acknowledged (a failure older than
/// 8s is MORE persistent, never less).
pub fn failure_badge_shown(failed_at: f64, now: f64) -> bool {
    now >= failed_at
}

/// The log lines relevant to one addon: every line that mentions its key,
/// its name, or one of its folder names (case-insensitive substring).
/// `needles` are pre-lowercased by the caller (`trace_needles`).
pub fn addon_trace<'a>(logs: impl Iterator<Item = &'a str>, needles: &[String]) -> Vec<String> {
    logs.filter(|line| {
        let l = line.to_lowercase();
        needles.iter().any(|n| !n.is_empty() && l.contains(n))
    })
    .map(|s| s.to_string())
    .collect()
}

/// Lowercased needles identifying one addon in the log: key, name, folders.
pub fn trace_needles(key: &str, name: &str, folders: &[String]) -> Vec<String> {
    let mut v: Vec<String> = vec![key.to_lowercase(), name.to_lowercase()];
    v.extend(folders.iter().map(|f| f.to_lowercase()));
    v.retain(|s| s.len() >= 2);
    v
}

/// AF-UX3b spec 5: "Update all" completion, reported in the UI (status
/// bar banner) and not only the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyReport {
    /// How many addons the batch targeted.
    pub total: usize,
    /// How many installed successfully.
    pub updated: usize,
    /// How many failed.
    pub failed: usize,
}

impl ApplyReport {
    pub fn summary(&self) -> String {
        if self.failed == 0 {
            format!("Update all: {} addon(s) updated", self.updated)
        } else {
            format!(
                "Update all: {} updated, {} failed",
                self.updated, self.failed
            )
        }
    }

    pub fn is_clean(&self) -> bool {
        self.failed == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_then_done_then_sweep_at_ttl() {
        let mut rs = RowStates::default();
        rs.running("curse:1", "download", 0.4);
        assert!(matches!(
            rs.badge("curse:1", 0.0),
            Some(RowStatus::Running { frac, .. }) if (frac - 0.4).abs() < 1e-6
        ));
        rs.done("curse:1", "installed 1.2.3", 10.0);
        assert!(matches!(
            rs.badge("curse:1", 10.0),
            Some(RowStatus::Done { .. })
        ));
        // Done self-dismisses at the TTL
        assert!(rs.badge("curse:1", 10.0 + DONE_TTL_SECS).is_none());
        rs.sweep(10.0 + DONE_TTL_SECS);
        assert!(rs.get("curse:1").is_none());
    }

    #[test]
    fn failure_badge_survives_far_beyond_8_seconds_of_simulated_time() {
        // Spec 5 core rule: a failure icon does NOT self-dismiss within 8s.
        let mut rs = RowStates::default();
        rs.failed("curse:1", "download timed out", 100.0);
        for t in [100.0, 108.0, 108.0 + 1.0, 600.0, 999_999.0] {
            assert!(
                matches!(
                    rs.badge("curse:1", t),
                    Some(RowStatus::Failed {
                        acknowledged: false,
                        ..
                    })
                ),
                "failure badge missing at t={t}"
            );
            assert!(failure_badge_shown(100.0, t), "shown flag false at t={t}");
        }
        // and the sweep never drops it
        rs.sweep(100.0 + 24.0 * 3600.0);
        assert!(rs.badge("curse:1", 100.0 + 24.0 * 3600.0).is_some());
    }

    #[test]
    fn failure_clears_only_on_acknowledge_or_retry() {
        let mut rs = RowStates::default();
        rs.failed("curse:1", "boom", 0.0);
        // a retry in flight replaces the failure badge
        rs.running("curse:1", "download", 0.1);
        assert!(matches!(
            rs.badge("curse:1", 5.0),
            Some(RowStatus::Running { .. })
        ));
        // fails again: a fresh, unacknowledged badge
        rs.failed("curse:1", "boom again", 6.0);
        assert_eq!(rs.unacknowledged_failures(), 1);
        // acknowledge from the trace window: the badge is cleared by the tab
        rs.acknowledge("curse:1");
        assert_eq!(rs.unacknowledged_failures(), 0);
        match rs.get("curse:1") {
            Some(RowStatus::Failed { acknowledged, .. }) => assert!(*acknowledged),
            other => panic!("expected acknowledged failure, got {other:?}"),
        }
    }

    #[test]
    fn done_is_not_a_failure_and_sweep_leaves_running() {
        let mut rs = RowStates::default();
        rs.running("curse:2", "download", 0.5);
        rs.done("curse:3", "installed 1.0", 0.0);
        assert!(!rs.get("curse:2").unwrap().is_failure());
        rs.sweep(DONE_TTL_SECS + 1.0);
        assert!(rs.get("curse:3").is_none(), "Done swept");
        assert!(rs.get("curse:2").is_some(), "Running never swept");
    }

    #[test]
    fn scan_running_rows_clear_at_scan_done_without_touching_downloads() {
        let mut rs = RowStates::default();
        rs.running("curse:1", "scanning", 0.2);
        rs.running("curse:2", "download", 0.7);
        rs.clear_running_with_phase_prefix("scan");
        assert!(rs.get("curse:1").is_none());
        assert!(rs.get("curse:2").is_some());
    }

    #[test]
    fn trace_extraction_returns_only_that_addons_lines() {
        let needles = trace_needles(
            "curse:2382",
            "BigWigs",
            &["BigWigs".to_string(), "BigWigs_Core".to_string()],
        );
        let logs = [
            "scan done: 12 matched, 0 unmanaged",
            "BigWigs: installed 1.2.3",
            "FAILED curse:2382: download timed out",
            "checking DBM for updates",
            "updating BigWigs_Core to 9.5", // folder of THIS addon
            "apply done: 1 updated, 0 failed",
        ];
        let trace = addon_trace(logs.iter().copied(), &needles);
        assert_eq!(
            trace,
            vec![
                "BigWigs: installed 1.2.3",
                "FAILED curse:2382: download timed out",
                "updating BigWigs_Core to 9.5",
            ]
        );
        // a log with no mention of the addon yields an empty trace
        assert!(addon_trace(["scan done: 12 matched"].iter().copied(), &needles).is_empty());
    }

    #[test]
    fn trace_needles_drop_short_noise_tokens() {
        let needles = trace_needles("a:1", "A", &["B".to_string()]);
        assert_eq!(needles, vec!["a:1".to_string()]);
    }

    #[test]
    fn update_all_completion_surfaces_in_the_model() {
        // Spec 5: "Update all" completion reported in the UI, not only the
        // log: the worker emits ApplyDone, the app stores the report as the
        // status-bar banner; the model carries the counts + summary.
        let clean = ApplyReport {
            total: 5,
            updated: 5,
            failed: 0,
        };
        assert!(clean.is_clean());
        assert_eq!(clean.summary(), "Update all: 5 addon(s) updated");
        let partial = ApplyReport {
            total: 5,
            updated: 4,
            failed: 1,
        };
        assert!(!partial.is_clean());
        assert_eq!(partial.summary(), "Update all: 4 updated, 1 failed");
        let hard_fail = ApplyReport {
            total: 3,
            updated: 0,
            failed: 3,
        };
        assert_eq!(hard_fail.summary(), "Update all: 0 updated, 3 failed");
    }

    #[test]
    fn running_fraction_clamps() {
        let mut rs = RowStates::default();
        rs.running("k", "download", 1.7);
        assert!(matches!(rs.get("k"),
            Some(RowStatus::Running { frac, .. }) if (*frac - 1.0).abs() < 1e-6));
        rs.running("k", "download", -2.0);
        assert!(matches!(rs.get("k"),
            Some(RowStatus::Running { frac, .. }) if *frac == 0.0));
    }
}
