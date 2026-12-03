use jiff::{SignedDuration, Timestamp};
use stint_core::{AccountId, QuotaWindow, WindowKind};

use crate::format;
use crate::menu::{provider_name, scope_name};
use crate::quota::AccountQuota;

pub(crate) const ENABLED_SETTING: &str = "usage_alerts_enabled";
pub(crate) const THRESHOLD_SETTING: &str = "usage_alert_threshold";
pub(crate) const SENT_SETTING: &str = "usage_alerts_sent";
pub(crate) const DEFAULT_THRESHOLD: u32 = 90;
pub(crate) const THRESHOLDS: std::ops::RangeInclusive<u32> = 50..=100;

// Providers report the same reset a little differently from one read to the next, and
// the next period's reset is hours later, so resets this close are one period.
const SAME_PERIOD: SignedDuration = SignedDuration::from_hours(1);
// How long an alert for a window without a reset time holds: one 5-hour period.
const PERIOD: SignedDuration = SignedDuration::from_hours(5);

/// A notification to post: an account's 5-hour usage reached the threshold.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UsageAlert {
    pub account_id: i64,
    /// Ties the notification to its account, group, and period, such as
    /// "usage-3-gemini-1790100000"; banners with different identifiers never replace each other.
    pub identifier: String,
    /// "5-Hour Usage Reached 90%".
    pub title: String,
    /// "Claude · Work", or "Antigravity · Personal · Gemini" for a model group.
    pub subtitle: String,
    /// "91% used · Resets in 1h 12m", or "91% used" when the reset time is unknown.
    pub body: String,
}

/// The 5-hour period an alert was sent for, per account and model group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) account: AccountId,
    /// The model group; empty for the plan-wide window.
    pub(crate) scope: String,
    pub(crate) resets_at: Option<Timestamp>,
    pub(crate) alerted_at: Timestamp,
}

impl Sent {
    /// Whether a window of `account` and `scope` resetting at `resets_at` is this period.
    /// An unknown reset on either side counts as the same period, so a reset time that
    /// comes and goes sends nothing twice.
    fn same_period(&self, account: AccountId, scope: &str, resets_at: Option<Timestamp>) -> bool {
        if self.account != account || self.scope != scope {
            return false;
        }
        match (self.resets_at, resets_at) {
            (Some(a), Some(b)) => a.duration_since(b).abs() < SAME_PERIOD,
            _ => true,
        }
    }

    /// Whether the period may still be running at `now`: until shortly after its reset,
    /// or one period after the alert when the reset is unknown.
    fn current(&self, now: Timestamp) -> bool {
        match self.resets_at {
            Some(at) => at + SAME_PERIOD > now,
            None => self.alerted_at + PERIOD > now,
        }
    }
}

/// The alert choices and the periods already alerted for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Alerts {
    pub(crate) enabled: bool,
    pub(crate) threshold: u32,
    pub(crate) sent: Vec<Sent>,
    // The sent periods as last stored, so a failed write is tried again.
    saved: String,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: DEFAULT_THRESHOLD,
            sent: Vec::new(),
            saved: String::new(),
        }
    }
}

impl Alerts {
    /// The stored values read back; anything missing or unreadable is the default. Entries
    /// stored without the time sent count as sent at `now`.
    pub(crate) fn parse(
        enabled: Option<&str>,
        threshold: Option<&str>,
        sent: Option<&str>,
        now: Timestamp,
    ) -> Self {
        let defaults = Self::default();
        Self {
            enabled: enabled.map_or(defaults.enabled, |value| value != "false"),
            threshold: threshold
                .and_then(|value| value.parse().ok())
                .filter(|value| THRESHOLDS.contains(value))
                .unwrap_or(defaults.threshold),
            sent: sent.map_or_else(Vec::new, |value| parse_sent(value, now)),
            saved: sent.unwrap_or_default().to_owned(),
        }
    }

    /// The sent periods as stored: "account:reset:sent:scope" entries, times in seconds,
    /// the reset empty when unknown and the scope empty for the plan-wide window.
    pub(crate) fn sent_value(&self) -> String {
        let entries: Vec<String> = self
            .sent
            .iter()
            .map(|sent| {
                let at = sent
                    .resets_at
                    .map_or_else(String::new, |at| at.as_second().to_string());
                format!(
                    "{}:{at}:{}:{}",
                    sent.account.get(),
                    sent.alerted_at.as_second(),
                    sent.scope
                )
            })
            .collect();
        entries.join(",")
    }

    /// The sent periods to store, when they changed since the last successful write.
    pub(crate) fn unsaved(&self) -> Option<String> {
        let value = self.sent_value();
        (value != self.saved).then_some(value)
    }

    /// Records that `value` was stored.
    pub(crate) fn saved(&mut self, value: String) {
        self.saved = value;
    }

    /// Forgets the periods of a removed account.
    pub(crate) fn forget(&mut self, account: AccountId) {
        self.sent.retain(|sent| sent.account != account);
    }

    /// The alerts due now, remembered as sent. Periods that ended are forgotten first.
    pub(crate) fn take(&mut self, accounts: &[AccountQuota], now: Timestamp) -> Vec<UsageAlert> {
        self.sent.retain(|sent| sent.current(now));
        if !self.enabled {
            return Vec::new();
        }
        let mut alerts = Vec::new();
        for account in accounts {
            for window in five_hour(account, now) {
                if window.used.get() < f64::from(self.threshold) {
                    continue;
                }
                let scope = window.scope.as_deref().unwrap_or_default();
                let known = self
                    .sent
                    .iter_mut()
                    .find(|sent| sent.same_period(account.id, scope, window.resets_at));
                if let Some(sent) = known {
                    // A reset time learned later keeps the period from ending early.
                    if sent.resets_at.is_none() {
                        sent.resets_at = window.resets_at;
                    }
                    continue;
                }
                self.sent.push(Sent {
                    account: account.id,
                    scope: scope.to_owned(),
                    resets_at: window.resets_at,
                    alerted_at: now,
                });
                alerts.push(alert(account, window, self.threshold, now));
            }
        }
        alerts
    }
}

/// Reads stored entries; the older "account:reset" form is a plan-wide period sent `now`.
fn parse_sent(value: &str, now: Timestamp) -> Vec<Sent> {
    let second = |text: &str| Timestamp::from_second(text.parse().ok()?).ok();
    value
        .split(',')
        .filter_map(|entry| {
            let mut parts = entry.splitn(4, ':');
            let account = AccountId::new(parts.next()?.parse().ok()?);
            let at = parts.next()?;
            let resets_at = if at.is_empty() {
                None
            } else {
                Some(second(at)?)
            };
            let alerted_at = match parts.next() {
                Some(text) => second(text)?,
                None => now,
            };
            let scope = parts.next().unwrap_or_default().to_owned();
            Some(Sent {
                account,
                scope,
                resets_at,
                alerted_at,
            })
        })
        .collect()
}

/// The account's current 5-hour windows: the plan-wide one and each model group's. Old
/// numbers and ended periods have none.
fn five_hour(account: &AccountQuota, now: Timestamp) -> impl Iterator<Item = &QuotaWindow> {
    let fresh = account.error.is_none();
    account.windows.iter().filter(move |w| {
        fresh && w.kind == WindowKind::FiveHour && w.resets_at.is_none_or(|at| at > now)
    })
}

fn alert(
    account: &AccountQuota,
    window: &QuotaWindow,
    threshold: u32,
    now: Timestamp,
) -> UsageAlert {
    let used = format!("{:.0}% used", window.used.get());
    let body = match window.resets_at {
        Some(at) => format!(
            "{used} · Resets in {}",
            format::duration(at.duration_since(now))
        ),
        None => used,
    };
    let period = window
        .resets_at
        .map_or_else(String::new, |at| at.as_second().to_string());
    let mut subtitle = format!("{} · {}", provider_name(account.provider), account.name);
    let mut identifier = format!("usage-{}-", account.id.get());
    if let Some(scope) = &window.scope {
        subtitle = format!("{subtitle} · {}", scope_name(scope));
        identifier = format!("{identifier}{scope}-");
    }
    UsageAlert {
        account_id: account.id.get(),
        identifier: format!("{identifier}{period}"),
        title: format!("5-Hour Usage Reached {threshold}%"),
        subtitle,
        body,
    }
}

#[cfg(test)]
mod tests {
    use stint_core::Percentage;

    use super::*;
    use crate::mock;
    use crate::quota::FetchError;

    fn now() -> Timestamp {
        "2026-11-25T13:00:00Z".parse().unwrap()
    }

    /// The default scenario: Claude Personal at 77% with 1h 12m to go.
    fn accounts() -> Vec<AccountQuota> {
        mock::scenario("default", now()).unwrap()
    }

    fn set_five_hour(account: &mut AccountQuota, used: f64, resets_at: Option<Timestamp>) {
        account.windows.retain(|w| w.kind != WindowKind::FiveHour);
        account.windows.push(QuotaWindow {
            kind: WindowKind::FiveHour,
            scope: None,
            used: Percentage::new(used).unwrap(),
            resets_at,
        });
    }

    fn work_at(used: f64) -> Vec<AccountQuota> {
        let mut list = accounts();
        let reset = now() + SignedDuration::from_mins(72);
        set_five_hour(&mut list[0], used, Some(reset));
        list.truncate(1);
        list
    }

    #[test]
    fn alerts_once_per_period_with_the_approved_copy() {
        let mut alerts = Alerts::default();
        let list = work_at(91.0);
        let sent = alerts.take(&list, now());
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "5-Hour Usage Reached 90%");
        assert_eq!(sent[0].subtitle, "Claude · Personal");
        assert_eq!(sent[0].body, "91% used · Resets in 1h 12m");
        assert_eq!(alerts.take(&list, now()), []);
    }

    #[test]
    fn below_the_threshold_or_disabled_sends_nothing() {
        let mut alerts = Alerts::default();
        assert_eq!(alerts.take(&work_at(89.0), now()), []);
        alerts.enabled = false;
        assert_eq!(alerts.take(&work_at(95.0), now()), []);
        assert_eq!(alerts.sent, []);
    }

    #[test]
    fn a_new_reset_rearms_and_a_jittered_one_does_not() {
        let mut alerts = Alerts::default();
        let mut list = work_at(95.0);
        assert_eq!(alerts.take(&list, now()).len(), 1);

        let reset = now() + SignedDuration::from_mins(72) + SignedDuration::from_secs(3);
        set_five_hour(&mut list[0], 96.0, Some(reset));
        assert_eq!(alerts.take(&list, now()), []);

        let later = now() + SignedDuration::from_hours(3);
        set_five_hour(
            &mut list[0],
            92.0,
            Some(later + SignedDuration::from_hours(4)),
        );
        assert_eq!(alerts.take(&list, later).len(), 1);
        assert_eq!(alerts.sent.len(), 1);
    }

    #[test]
    fn lowering_the_threshold_fires_and_raising_does_not() {
        let mut alerts = Alerts::default();
        let list = work_at(85.0);
        assert_eq!(alerts.take(&list, now()), []);
        alerts.threshold = 80;
        let sent = alerts.take(&list, now());
        assert_eq!(sent[0].title, "5-Hour Usage Reached 80%");
        alerts.threshold = 50;
        assert_eq!(alerts.take(&list, now()), []);
    }

    #[test]
    fn several_accounts_each_get_one() {
        let mut alerts = Alerts::default();
        let mut list = accounts();
        let reset = Some(now() + SignedDuration::from_hours(3));
        set_five_hour(&mut list[0], 92.0, reset);
        set_five_hour(&mut list[2], 100.0, None);
        let sent = alerts.take(&list, now());
        let ids: Vec<i64> = sent.iter().map(|a| a.account_id).collect();
        assert_eq!(ids, [list[0].id.get(), list[2].id.get()]);
        assert_eq!(sent[1].body, "100% used");
    }

    #[test]
    fn old_numbers_and_ended_periods_send_nothing() {
        let mut alerts = Alerts::default();
        let mut list = work_at(95.0);
        list[0].error = Some(FetchError::Offline);
        assert_eq!(alerts.take(&list, now()), []);

        let mut list = work_at(95.0);
        set_five_hour(
            &mut list[0],
            95.0,
            Some(now() - SignedDuration::from_mins(1)),
        );
        assert_eq!(alerts.take(&list, now()), []);
    }

    #[test]
    fn removed_accounts_and_ended_periods_are_forgotten() {
        let mut alerts = Alerts::default();
        alerts.take(&work_at(95.0), now());
        assert_eq!(alerts.sent.len(), 1);
        // No accounts, as when they could not be read, keeps what was sent.
        alerts.take(&[], now());
        assert_eq!(alerts.sent.len(), 1);
        assert_eq!(alerts.take(&work_at(95.0), now()), []);
        alerts.forget(work_at(95.0)[0].id);
        assert_eq!(alerts.sent, []);

        alerts.take(&work_at(95.0), now());
        let after_reset = now() + SignedDuration::from_hours(3);
        alerts.take(&work_at(10.0), after_reset);
        assert_eq!(alerts.sent, []);
    }

    #[test]
    fn settings_round_trip_and_fall_back_to_defaults() {
        let mut alerts = Alerts::default();
        alerts.take(&work_at(95.0), now());
        alerts.sent.push(Sent {
            account: AccountId::new(9),
            scope: "3p".to_owned(),
            resets_at: None,
            alerted_at: now(),
        });
        let value = alerts.sent_value();
        let mut back = Alerts::parse(Some("true"), Some("90"), Some(&value), now());
        assert_eq!(back.sent, alerts.sent);
        assert_eq!(back.unsaved(), None);
        back.saved(String::new());
        assert_eq!(back.unsaved(), Some(value));

        let fallback = Alerts::parse(None, Some("40"), Some("x,1:y,"), now());
        assert_eq!(fallback.sent, []);
        assert_eq!(fallback.threshold, DEFAULT_THRESHOLD);
        assert!(!Alerts::parse(Some("false"), None, None, now()).enabled);
    }

    #[test]
    fn the_older_stored_form_reads_as_plan_wide() {
        let old = Alerts::parse(None, None, Some("3:1790100000,4:"), now());
        assert_eq!(old.sent.len(), 2);
        assert_eq!(old.sent[0].scope, "");
        assert_eq!(
            old.sent[0].resets_at,
            Some(Timestamp::from_second(1_790_100_000).unwrap())
        );
        assert_eq!(old.sent[1].resets_at, None);
        assert_eq!(old.sent[1].alerted_at, now());
    }

    fn scoped(account: &mut AccountQuota, scope: &str, used: f64, mins: i64) {
        account.windows.push(QuotaWindow {
            kind: WindowKind::FiveHour,
            scope: Some(scope.to_owned()),
            used: Percentage::new(used).unwrap(),
            resets_at: Some(now() + SignedDuration::from_mins(mins)),
        });
    }

    #[test]
    fn model_groups_alert_separately_and_once_each() {
        let mut alerts = Alerts::default();
        let mut list = mock::scenario("antigravity", now()).unwrap();
        list.truncate(1);
        list[0].windows.clear();
        scoped(&mut list[0], "gemini", 95.0, 60);
        scoped(&mut list[0], "3p", 91.0, 120);
        let sent = alerts.take(&list, now());
        let subtitles: Vec<&str> = sent.iter().map(|a| a.subtitle.as_str()).collect();
        assert_eq!(
            subtitles,
            [
                "Antigravity · Personal · Gemini",
                "Antigravity · Personal · Claude & GPT"
            ]
        );
        assert_ne!(sent[0].identifier, sent[1].identifier);
        assert!(sent[0].identifier.contains("gemini"));
        assert_eq!(alerts.take(&list, now()), []);
    }

    #[test]
    fn an_unknown_reset_on_either_side_is_the_same_period() {
        let reset = Some(now() + SignedDuration::from_mins(72));
        let mut alerts = Alerts::default();
        let mut list = work_at(95.0);
        set_five_hour(&mut list[0], 95.0, None);
        assert_eq!(alerts.take(&list, now()).len(), 1);
        set_five_hour(&mut list[0], 96.0, reset);
        assert_eq!(alerts.take(&list, now()), []);
        // Upgraded to the known reset.
        assert_eq!(alerts.sent[0].resets_at, reset);

        let mut alerts = Alerts::default();
        set_five_hour(&mut list[0], 95.0, reset);
        assert_eq!(alerts.take(&list, now()).len(), 1);
        set_five_hour(&mut list[0], 96.0, None);
        assert_eq!(alerts.take(&list, now()), []);
        assert_eq!(alerts.sent[0].resets_at, reset);
    }

    #[test]
    fn an_alert_without_a_reset_expires_after_a_period() {
        let mut alerts = Alerts::default();
        let mut list = work_at(95.0);
        set_five_hour(&mut list[0], 95.0, None);
        assert_eq!(alerts.take(&list, now()).len(), 1);
        let soon = now() + SignedDuration::from_hours(4);
        assert_eq!(alerts.take(&list, soon), []);
        let later = now() + SignedDuration::from_hours(5);
        assert_eq!(alerts.take(&list, later).len(), 1);
    }

    #[test]
    fn exactly_the_threshold_alerts() {
        let mut alerts = Alerts::default();
        assert_eq!(alerts.take(&work_at(90.0), now()).len(), 1);
    }

    #[test]
    fn turning_alerts_back_on_does_not_resend_a_period() {
        let mut alerts = Alerts::default();
        let list = work_at(95.0);
        assert_eq!(alerts.take(&list, now()).len(), 1);
        alerts.enabled = false;
        assert_eq!(alerts.take(&list, now()), []);
        alerts.enabled = true;
        assert_eq!(alerts.take(&list, now()), []);
    }
}
