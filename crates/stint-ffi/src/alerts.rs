use jiff::{SignedDuration, Timestamp};
use stint_core::{AccountId, QuotaWindow, WindowKind};

use crate::format;
use crate::menu::provider_name;
use crate::quota::AccountQuota;

pub(crate) const ENABLED_SETTING: &str = "usage_alerts_enabled";
pub(crate) const THRESHOLD_SETTING: &str = "usage_alert_threshold";
pub(crate) const SENT_SETTING: &str = "usage_alerts_sent";
pub(crate) const DEFAULT_THRESHOLD: u32 = 90;
pub(crate) const THRESHOLDS: std::ops::RangeInclusive<u32> = 50..=100;

// Providers report the same reset a little differently from one read to the next, and
// the next period's reset is hours later, so resets this close are one period.
const SAME_PERIOD: SignedDuration = SignedDuration::from_hours(1);

/// A notification to post: an account's 5-hour usage reached the threshold.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UsageAlert {
    pub account_id: i64,
    /// Ties the notification to its account and period, such as "usage-3-1790100000".
    pub identifier: String,
    /// "5-Hour Usage Reached 90%".
    pub title: String,
    /// "Claude · Work".
    pub subtitle: String,
    /// "91% used · Resets in 1h 12m", or "91% used" when the reset time is unknown.
    pub body: String,
}

/// The 5-hour period an alert was sent for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) account: AccountId,
    pub(crate) resets_at: Option<Timestamp>,
}

impl Sent {
    fn same_period(self, account: AccountId, resets_at: Option<Timestamp>) -> bool {
        if self.account != account {
            return false;
        }
        match (self.resets_at, resets_at) {
            (None, None) => true,
            (Some(a), Some(b)) => a.duration_since(b).abs() < SAME_PERIOD,
            _ => false,
        }
    }
}

/// The alert choices and the periods already alerted for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Alerts {
    pub(crate) enabled: bool,
    pub(crate) threshold: u32,
    pub(crate) sent: Vec<Sent>,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: DEFAULT_THRESHOLD,
            sent: Vec::new(),
        }
    }
}

impl Alerts {
    /// The stored values read back; anything missing or unreadable is the default.
    pub(crate) fn parse(
        enabled: Option<&str>,
        threshold: Option<&str>,
        sent: Option<&str>,
    ) -> Self {
        let defaults = Self::default();
        Self {
            enabled: enabled.map_or(defaults.enabled, |value| value != "false"),
            threshold: threshold
                .and_then(|value| value.parse().ok())
                .filter(|value| THRESHOLDS.contains(value))
                .unwrap_or(defaults.threshold),
            sent: sent.map_or_else(Vec::new, parse_sent),
        }
    }

    /// The sent periods as stored: "3:1790100000,4:", seconds, empty for an unknown reset.
    pub(crate) fn sent_value(&self) -> String {
        let entries: Vec<String> = self
            .sent
            .iter()
            .map(|sent| {
                let at = sent
                    .resets_at
                    .map_or_else(String::new, |at| at.as_second().to_string());
                format!("{}:{at}", sent.account.get())
            })
            .collect();
        entries.join(",")
    }

    /// The alerts due now, remembered as sent. Periods of removed accounts and periods that
    /// ended are forgotten first.
    pub(crate) fn take(&mut self, accounts: &[AccountQuota], now: Timestamp) -> Vec<UsageAlert> {
        self.sent.retain(|sent| {
            let exists = accounts.iter().any(|a| a.id == sent.account);
            let current = sent.resets_at.is_none_or(|at| at + SAME_PERIOD > now);
            exists && current
        });
        if !self.enabled {
            return Vec::new();
        }
        let mut alerts = Vec::new();
        for account in accounts {
            let Some(window) = five_hour(account, now) else {
                continue;
            };
            if window.used.get() < f64::from(self.threshold) {
                continue;
            }
            if self
                .sent
                .iter()
                .any(|sent| sent.same_period(account.id, window.resets_at))
            {
                continue;
            }
            self.sent.push(Sent {
                account: account.id,
                resets_at: window.resets_at,
            });
            alerts.push(alert(account, window, self.threshold, now));
        }
        alerts
    }
}

fn parse_sent(value: &str) -> Vec<Sent> {
    value
        .split(',')
        .filter_map(|entry| {
            let (account, at) = entry.split_once(':')?;
            let account = AccountId::new(account.parse().ok()?);
            let resets_at = if at.is_empty() {
                None
            } else {
                Some(Timestamp::from_second(at.parse().ok()?).ok()?)
            };
            Some(Sent { account, resets_at })
        })
        .collect()
}

/// The account's current 5-hour window: the plan-wide one, else the most used of its
/// scoped ones. Old numbers and ended periods have none.
fn five_hour(account: &AccountQuota, now: Timestamp) -> Option<&QuotaWindow> {
    if account.error.is_some() {
        return None;
    }
    let current =
        |w: &&QuotaWindow| w.kind == WindowKind::FiveHour && w.resets_at.is_none_or(|at| at > now);
    let windows = || account.windows.iter().filter(current);
    windows()
        .find(|w| w.scope.is_none())
        .or_else(|| windows().max_by(|a, b| a.used.get().total_cmp(&b.used.get())))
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
    UsageAlert {
        account_id: account.id.get(),
        identifier: format!("usage-{}-{period}", account.id.get()),
        title: format!("5-Hour Usage Reached {threshold}%"),
        subtitle: format!("{} · {}", provider_name(account.provider), account.name),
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
        alerts.take(&[], now());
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
            resets_at: None,
        });
        let value = alerts.sent_value();
        let back = Alerts::parse(Some("true"), Some("90"), Some(&value));
        assert_eq!(back, alerts);

        let fallback = Alerts::parse(None, Some("40"), Some("x,1:y,"));
        assert_eq!(fallback, Alerts::default());
        assert!(!Alerts::parse(Some("false"), None, None).enabled);
    }
}
