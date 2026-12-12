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

/// AF-UI2-C2 (AFUI-13): the canonical in-progress vocabulary (INT-8 phase
/// table, UX §3 startup map). The single mapping from internal phase keys to
/// surface words; every render site goes through it.
pub fn phase_label(phase: &str) -> String {
    match phase {
        "scanning" => "List addons",
        "enriching" => "Identify sources",
        "checking" => "Check updates",
        "download" => "download",
        "extract" => "extract",
        "backup" => "backup",
        "swapping" => "swapping",
        "done" => "done",
        other => other,
    }
    .to_string()
}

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
    // AF-UI2-C3 (AFUI-10): the apply banner's failure count text was
    // replaced by the `Show n failed` action; the API stays (the row-state
    // model is public, the sweep tests exercise it)
    #[allow(dead_code)]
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
    #[allow(dead_code)] // see `is_failure` (AFUI-10 replaced the count text)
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
    /// AF-UI2-C1 (AFUI-1b): the batch ended at a cooperative Stop boundary;
    /// the remaining addons were not attempted.
    pub stopped: bool,
}

impl ApplyReport {
    pub fn summary(&self) -> String {
        if self.stopped {
            // AF-UI2-C1 (AFUI-1b): honest stop language - a stopped batch is
            // not "all done"; the counter shows how far the batch got.
            format!(
                "Update stopped: {} of {} installed",
                self.updated.min(self.total),
                self.total
            )
        } else if self.failed == 0 {
            format!(
                "Update all: {} updated",
                crate::design::plural(self.updated, "addon")
            )
        } else {
            format!(
                "Update all: {} updated, {} failed",
                crate::design::plural(self.updated, "addon"),
                self.failed
            )
        }
    }

    pub fn is_clean(&self) -> bool {
        self.failed == 0 && !self.stopped
    }

    /// AF-UI2-C3 (AFUI-10 / UX P1-1): the banner's ACTION: `Show n failed`
    /// - the fix for "see the row icons". Empty for a clean batch.
    pub fn show_failed_label(&self) -> String {
        if self.failed == 0 {
            String::new()
        } else {
            format!("Show {n} failed", n = self.failed)
        }
    }
}

/// AF-UI2-C3 (AFUI-10 / A-8, lead call D1): the row state chip - icon +
/// WORD, rendered from the same `badge` state as the old glyph.
pub fn chip_text(status: &RowStatus) -> String {
    match status {
        RowStatus::Running { phase, .. } => format!("\u{27f3} {}", phase_label(phase)),
        RowStatus::Done { .. } => "\u{2713} Done".to_string(),
        RowStatus::Failed { .. } => "\u{26a0} Failed".to_string(),
    }
}

/// AF-UI2-C3 (AFUI-10 / INT-6): the failed row's sub-line - the reason as
/// text (keyboard/touch reachable; the trace open stays one click away).
pub fn failure_sub_line(reason: &str) -> String {
    format!("\u{26a0} {reason} \u{2014} open Trace")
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
            stopped: false,
        };
        assert!(clean.is_clean());
        assert_eq!(clean.summary(), "Update all: 5 addons updated");
        let partial = ApplyReport {
            total: 5,
            updated: 4,
            failed: 1,
            stopped: false,
        };
        assert!(!partial.is_clean());
        assert_eq!(partial.summary(), "Update all: 4 addons updated, 1 failed");
        let hard_fail = ApplyReport {
            total: 3,
            updated: 0,
            failed: 3,
            stopped: false,
        };
        assert_eq!(
            hard_fail.summary(),
            "Update all: 0 addons updated, 3 failed"
        );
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

/// AF-UI2-C1 (AFUI-1b): a cooperative Stop during an apply batch must be
/// reported honestly in the persistent banner (not as a silent success).
#[cfg(test)]
mod af_ui2c1_apply_report_tests {
    use super::ApplyReport;

    #[test]
    fn stopped_batch_reports_stopped_not_done() {
        let rep = ApplyReport {
            total: 5,
            updated: 2,
            failed: 0,
            stopped: true,
        };
        assert_eq!(rep.summary(), "Update stopped: 2 of 5 installed");
        assert!(!rep.is_clean(), "a stopped batch is not a clean Update all");
    }

    #[test]
    fn unstopped_reports_keep_their_text() {
        let clean = ApplyReport {
            total: 4,
            updated: 4,
            failed: 0,
            stopped: false,
        };
        assert_eq!(clean.summary(), "Update all: 4 addons updated");
        assert!(clean.is_clean());
        let partial = ApplyReport {
            total: 4,
            updated: 3,
            failed: 1,
            stopped: false,
        };
        assert_eq!(partial.summary(), "Update all: 3 addons updated, 1 failed");
    }
}

// AF-UI2-C2 (AFUI-13): the canonical phase vocabulary (INT-8 table + the
// UX §3 startup map: List addons -> Identify sources -> Check updates).
// One concept, one word: the internal keys map at the render boundary, the
// surface words are the app's ONLY phase vocabulary (row a11y, Actions cell,
// status bar, header cluster).
#[cfg(test)]
mod af_ui2c2_vocab_tests {
    use super::{phase_label, ApplyReport};

    #[test]
    fn the_canonical_phase_table() {
        // startup (surface words per the UX §3 map)
        assert_eq!(phase_label("scanning"), "List addons");
        assert_eq!(phase_label("enriching"), "Identify sources");
        assert_eq!(phase_label("checking"), "Check updates");
        // the install pipeline keeps its short lowercase verbs (INT-8)
        assert_eq!(phase_label("download"), "download");
        assert_eq!(phase_label("extract"), "extract");
        assert_eq!(phase_label("backup"), "backup");
        // the swap phase is named for what it is (INT-8: was `install`)
        assert_eq!(phase_label("swapping"), "swapping");
        // unknown keys pass through (never render empty)
        assert_eq!(phase_label("zzz"), "zzz");
    }

    #[test]
    fn apply_report_uses_real_plurals() {
        let one = ApplyReport {
            total: 3,
            updated: 1,
            failed: 2,
            stopped: false,
        };
        assert_eq!(one.summary(), "Update all: 1 addon updated, 2 failed");
        let many = ApplyReport {
            total: 3,
            updated: 2,
            failed: 0,
            stopped: false,
        };
        assert_eq!(many.summary(), "Update all: 2 addons updated");
    }
}

// AF-UI2-C3 (AFUI-10 / UX P1-1, A-8, INT-6): verify-after-update. The
// batch banner ended in "see the row icons" - an 18 px glyph hunt across
// 300 rows. It becomes an ACTION ROW (Show n failed / Dismiss), the badges
// become icon+word chips in a 62 px slot, and failed rows carry the reason
// as a sub-line. The gates below fail at the C2 tip.
#[cfg(test)]
mod af_ui2c3_verify_tests {
    use super::*;

    #[test]
    fn the_banner_offers_show_failed_not_a_glyph_hunt() {
        let rep = ApplyReport {
            total: 40,
            updated: 38,
            failed: 2,
            stopped: false,
        };
        assert_eq!(rep.summary(), "Update all: 38 addons updated, 2 failed");
        assert_eq!(rep.show_failed_label(), "Show 2 failed");
        let one = ApplyReport {
            total: 2,
            updated: 1,
            failed: 1,
            stopped: false,
        };
        assert_eq!(one.show_failed_label(), "Show 1 failed");
        // a clean batch has no failed to show
        let clean = ApplyReport {
            total: 4,
            updated: 4,
            failed: 0,
            stopped: false,
        };
        assert_eq!(clean.show_failed_label(), "");
    }

    #[test]
    fn the_badge_chips_are_icon_plus_word() {
        // A-8 (lead call D1: chips win): the three persistent states,
        // icon + WORD, inside the 62 px slot token
        assert_eq!(
            chip_text(&RowStatus::Running {
                phase: "download".into(),
                frac: 0.4
            }),
            "\u{27f3} download"
        );
        assert_eq!(
            chip_text(&RowStatus::Done {
                text: "installed 1.2.3".into(),
                at: 0.0
            }),
            "\u{2713} Done"
        );
        assert_eq!(
            chip_text(&RowStatus::Failed {
                text: "download timed out".into(),
                at: 0.0,
                acknowledged: false
            }),
            "\u{26a0} Failed"
        );
        // the slot is the AFUI-7 token: 18 -> 62 px (resize-matrix measured)
        assert_eq!(crate::design::col::BADGE_CHIP, 62.0);
    }

    #[test]
    fn the_failure_reason_rides_the_row_as_words() {
        // INT-6: the row is self-explanatory - the reason is text, not a
        // hover, keyboard/touch reachable
        assert_eq!(
            failure_sub_line("download timed out"),
            "\u{26a0} download timed out \u{2014} open Trace"
        );
    }
}
