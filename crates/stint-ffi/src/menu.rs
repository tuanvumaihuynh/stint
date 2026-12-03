//! What the status menu shows, as plain data. The Swift side only draws these entries.

use jiff::Timestamp;
use stint_core::{AccountId, ProviderId, QuotaWindow, WindowKind};

use crate::format;
use crate::quota::{AccountQuota, FetchError};

/// Everything the menu is drawn from.
#[derive(Debug, Clone, Default)]
pub(crate) struct MenuData {
    pub(crate) accounts: Vec<AccountQuota>,
    /// A refresh the user asked for is running, so the Refresh row says so.
    pub(crate) refreshing: bool,
    /// Any refresh is running, quiet or not. Accounts never read yet say they are loading.
    pub(crate) fetching: bool,
    /// The account the menu bar shows.
    pub(crate) pinned: Option<AccountId>,
}

/// One row of the menu, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Entry {
    /// App icon, "Stint", and a one-line status after a colored dot.
    Header {
        status: String,
        dot: Dot,
    },
    /// A provider name above its accounts.
    Section {
        title: String,
    },
    /// "Personal · Max 5x" over its readings. Choosing it pins the account.
    Account {
        id: i64,
        name: String,
        plan: Option<String>,
        subtitle: String,
        /// The menu bar shows this account.
        pinned: bool,
    },
    /// A passive two-line message, such as the empty state.
    Notice {
        title: String,
        subtitle: String,
    },
    Command {
        command: Command,
        subtitle: Option<String>,
        enabled: bool,
    },
    Separator,
}

/// The header dot: healthy, something needs attention, or nothing live to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Dot {
    Healthy,
    Attention,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Command {
    Refresh,
    AddAccount,
    OpenStint,
    Quit,
}

impl Command {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Refresh => "Refresh",
            Self::AddAccount => "Add Account…",
            Self::OpenStint => "Open Stint",
            Self::Quit => "Quit Stint",
        }
    }

    /// The key that, with ⌘, runs the command while the menu is open.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Refresh => "r",
            Self::AddAccount => "",
            Self::OpenStint => "o",
            Self::Quit => "q",
        }
    }
}

/// The providers of `accounts`, in the order their accounts first appear.
pub(crate) fn providers_of(accounts: &[AccountQuota]) -> Vec<ProviderId> {
    let mut providers = Vec::new();
    for account in accounts {
        if !providers.contains(&account.provider) {
            providers.push(account.provider);
        }
    }
    providers
}

/// The menu rows for `data` as of `now`.
pub(crate) fn entries(data: &MenuData, now: Timestamp) -> Vec<Entry> {
    let accounts = &data.accounts;
    let offline = is_offline(accounts);
    let mut rows = vec![header(data, offline), Entry::Separator];

    if accounts.is_empty() {
        rows.push(Entry::Notice {
            title: "No accounts yet".to_owned(),
            subtitle: "Add an account to start tracking usage.".to_owned(),
        });
        rows.push(command(Command::AddAccount, None, true));
    } else {
        for provider in providers_of(accounts) {
            let group = accounts.iter().filter(|a| a.provider == provider);
            rows.push(Entry::Section {
                title: provider_name(provider).to_owned(),
            });
            rows.extend(group.map(|account| Entry::Account {
                id: account.id.get(),
                name: account.name.clone(),
                plan: account.plan.clone(),
                subtitle: subtitle(account, data.fetching, offline, now),
                pinned: data.pinned == Some(account.id),
            }));
            rows.push(Entry::Separator);
        }
        rows.push(command(
            Command::Refresh,
            Some(refresh_subtitle(data, offline, now)),
            !data.refreshing,
        ));
    }

    rows.extend([
        Entry::Separator,
        command(Command::OpenStint, None, true),
        Entry::Separator,
        command(Command::Quit, None, true),
    ]);
    rows
}

fn command(command: Command, subtitle: Option<String>, enabled: bool) -> Entry {
    Entry::Command {
        command,
        subtitle,
        enabled,
    }
}

/// No account could connect, so the whole app is offline rather than one account. Lapsed
/// sign-ins stay lapsed offline, so they do not count against this.
pub(crate) fn is_offline(accounts: &[AccountQuota]) -> bool {
    let offline = |a: &&AccountQuota| a.error == Some(FetchError::Offline);
    let expired = |a: &&AccountQuota| a.error == Some(FetchError::SessionExpired);
    accounts.iter().any(|a| offline(&a)) && accounts.iter().all(|a| offline(&a) || expired(&a))
}

pub(crate) fn header(data: &MenuData, offline: bool) -> Entry {
    let total = data.accounts.len();
    let accounts = format::count(total, "account");
    let attention = data
        .accounts
        .iter()
        .filter(|a| needs_attention(a, offline))
        .count();

    let (status, dot) = if total == 0 {
        ("No accounts connected".to_owned(), Dot::Idle)
    } else if offline {
        (format!("Offline · {accounts}"), Dot::Idle)
    } else if attention > 0 {
        let verb = if attention == 1 { "needs" } else { "need" };
        (
            format!("{accounts} · {attention} {verb} attention"),
            Dot::Attention,
        )
    } else {
        (format!("Tracking {accounts}"), Dot::Healthy)
    };
    Entry::Header { status, dot }
}

/// An account the user has to act on, or that is failing on its own. Being signed out of
/// a provider and the whole app being offline are not counted.
fn needs_attention(account: &AccountQuota, offline: bool) -> bool {
    match &account.error {
        None | Some(FetchError::NotSignedIn) => false,
        Some(FetchError::Offline) => !offline,
        Some(_) => true,
    }
}

/// An account with nothing to show yet while a refresh reads it for the first time.
pub(crate) fn loading(account: &AccountQuota, fetching: bool) -> bool {
    fetching
        && account.error.is_none()
        && account.fetched_at.is_none()
        && account.windows.is_empty()
}

fn subtitle(account: &AccountQuota, fetching: bool, offline: bool, now: Timestamp) -> String {
    let name = provider_name(account.provider);
    match &account.error {
        None if loading(account, fetching) => "Loading…".to_owned(),
        None => readings(&account.windows, now),
        // Offline as a whole: show the last numbers, the header and Refresh say they are old.
        Some(FetchError::Offline) if offline && !account.windows.is_empty() => {
            readings(&account.windows, now)
        }
        Some(FetchError::Offline) if offline => "Offline".to_owned(),
        Some(FetchError::Offline) => format!("Can't reach {name} · retrying on refresh"),
        Some(FetchError::SessionExpired) => "Session expired — sign in again".to_owned(),
        Some(FetchError::NotSignedIn) => "Not signed in".to_owned(),
        // The wait counts down from the deadline, so a menu opened later shows what is left.
        Some(FetchError::RateLimited { retry_at: Some(at) }) if *at > now => format!(
            "Rate limited · retry in {}",
            format::duration(at.duration_since(now))
        ),
        Some(FetchError::RateLimited { .. }) => "Rate limited".to_owned(),
        Some(FetchError::NeedsSetup) => format!("Needs setup in {name}"),
        Some(FetchError::CliMissing) => format!("{name} CLI not installed"),
    }
}

/// "5-hour 77% · Weekly 43% · resets 1h 12m", or "30-day 100% · Limit reached · resets 9d".
/// Accounts that only report model groups get a line per group, such as
/// "Gemini: 5-hour 20% · Weekly 6% · resets 4h".
pub(crate) fn readings(windows: &[QuotaWindow], now: Timestamp) -> String {
    let plan_wide: Vec<&QuotaWindow> = windows.iter().filter(|w| w.scope.is_none()).collect();
    if !plan_wide.is_empty() || windows.is_empty() {
        return line(&shown_windows(&plan_wide), now)
            .unwrap_or_else(|| "No usage reported yet".to_owned());
    }
    // Only model groups, such as Antigravity's: one line each, in the order reported.
    let mut scopes: Vec<&str> = Vec::new();
    for scope in windows.iter().filter_map(|w| w.scope.as_deref()) {
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    scopes
        .into_iter()
        .filter_map(|scope| {
            let group: Vec<&QuotaWindow> = windows
                .iter()
                .filter(|w| w.scope.as_deref() == Some(scope))
                .collect();
            let readings = line(&shown_windows(&group), now)?;
            Some(format!("{}: {readings}", scope_name(scope)))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// "5-hour 77% · Weekly 43% · resets 1h 12m" for one set of windows.
fn line(shown: &[&QuotaWindow], now: Timestamp) -> Option<String> {
    if shown.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = shown
        .iter()
        .map(|w| format!("{} {:.0}%", format::window_label(w.kind), w.used.get()))
        .collect();
    if shown.iter().any(|w| w.used.get() >= 100.0) {
        parts.push("Limit reached".to_owned());
    }
    let soonest = shown
        .iter()
        .filter_map(|w| w.resets_at)
        .filter(|at| *at > now)
        .min();
    if let Some(at) = soonest {
        parts.push(format!(
            "resets {}",
            format::duration(at.duration_since(now))
        ));
    }
    Some(parts.join(" · "))
}

/// The 5-hour and weekly windows of one group; groups without those show what they have.
fn shown_windows<'a>(group: &[&'a QuotaWindow]) -> Vec<&'a QuotaWindow> {
    let main: Vec<&QuotaWindow> = [WindowKind::FiveHour, WindowKind::SevenDay]
        .into_iter()
        .filter_map(|kind| group.iter().copied().find(|w| w.kind == kind))
        .collect();
    if main.is_empty() {
        group.to_vec()
    } else {
        main
    }
}

/// A model group's name, from the scope a provider reports it under.
pub(crate) fn scope_name(scope: &str) -> String {
    match scope {
        "gemini" => "Gemini".to_owned(),
        "3p" => "Claude & GPT".to_owned(),
        other => {
            let words = other.split(['-', '_']).filter(|word| !word.is_empty());
            words
                .map(|word| {
                    let mut chars = word.chars();
                    chars.next().map_or_else(String::new, |first| {
                        first.to_uppercase().chain(chars).collect()
                    })
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}

fn refresh_subtitle(data: &MenuData, offline: bool, now: Timestamp) -> String {
    if data.refreshing {
        return "Refreshing…".to_owned();
    }
    let latest = data.accounts.iter().filter_map(|a| a.fetched_at).max();
    let Some(latest) = latest else {
        return "Not updated yet".to_owned();
    };
    match (offline, format::age(now, latest)) {
        (true, Some(age)) => format!("Offline · showing {age}-old numbers"),
        (true, None) => "Offline · showing the last numbers".to_owned(),
        (false, Some(age)) => format!("Updated {age} ago"),
        (false, None) => "Updated just now".to_owned(),
    }
}

pub(crate) fn provider_name(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Claude => "Claude",
        ProviderId::Codex => "Codex",
        ProviderId::Antigravity => "Antigravity",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock;
    use jiff::SignedDuration;

    fn now() -> Timestamp {
        "2026-11-25T13:00:00Z".parse().unwrap()
    }

    fn data(scenario: &str) -> MenuData {
        MenuData {
            accounts: mock::scenario(scenario, now()).unwrap(),
            refreshing: mock::refreshing(scenario),
            fetching: mock::refreshing(scenario),
            pinned: None,
        }
    }

    fn accounts(rows: &[Entry]) -> Vec<(String, String)> {
        rows.iter()
            .filter_map(|row| match row {
                Entry::Account {
                    name,
                    plan,
                    subtitle,
                    ..
                } => {
                    let title = match plan {
                        Some(plan) => format!("{name} · {plan}"),
                        None => name.clone(),
                    };
                    Some((title, subtitle.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn section(title: &str) -> Entry {
        Entry::Section {
            title: title.to_owned(),
        }
    }

    fn header_of(rows: &[Entry]) -> (String, Dot) {
        match &rows[0] {
            Entry::Header { status, dot } => (status.clone(), *dot),
            other => panic!("first row is {other:?}"),
        }
    }

    fn refresh_of(rows: &[Entry]) -> (Option<String>, bool) {
        rows.iter()
            .find_map(|row| match row {
                Entry::Command {
                    command: Command::Refresh,
                    subtitle,
                    enabled,
                } => Some((subtitle.clone(), *enabled)),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn default_menu_matches_the_mockup() {
        let rows = entries(&data("default"), now());
        assert_eq!(
            header_of(&rows),
            ("7 accounts · 2 need attention".to_owned(), Dot::Attention)
        );
        let pairs = accounts(&rows);
        let expected = [
            (
                "Personal · Max 5x",
                "5-hour 77% · Weekly 43% · resets 1h 12m",
            ),
            ("Work · Team", "Session expired — sign in again"),
            ("Side · Pro", "5-hour 8% · Weekly 21% · resets 4h 10m"),
            ("Personal · Plus", "5-hour 34% · Weekly 61% · resets 2h 05m"),
            ("Work · Team", "Rate limited · retry in 4m"),
            ("Free · Free", "30-day 100% · Limit reached · resets 9d"),
            (
                "Personal · Pro",
                "Gemini: 5-hour 20% · Weekly 6% · resets 4h 15m\n\
                 Claude & GPT: 5-hour 23% · Weekly 12% · resets 3h 10m",
            ),
        ];
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(t, s)| ((*t).to_owned(), (*s).to_owned()))
            .collect();
        assert_eq!(pairs, expected);
        assert!(rows.contains(&section("Claude")));
        assert!(rows.contains(&section("Codex")));
        assert!(rows.contains(&section("Antigravity")));
        assert_eq!(refresh_of(&rows), (Some("Updated 2m ago".to_owned()), true));
    }

    #[test]
    fn pinned_account_is_marked() {
        let mut data = data("default");
        data.pinned = Some(data.accounts[3].id);
        let pinned: Vec<i64> = entries(&data, now())
            .iter()
            .filter_map(|row| match row {
                Entry::Account {
                    id, pinned: true, ..
                } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(pinned, vec![data.accounts[3].id.get()]);
    }

    #[test]
    fn group_names_read_plainly() {
        assert_eq!(scope_name("gemini"), "Gemini");
        assert_eq!(scope_name("3p"), "Claude & GPT");
        assert_eq!(scope_name("gemini-argon_wtu"), "Gemini Argon Wtu");
    }

    #[test]
    fn plan_wide_windows_hide_groups() {
        let mut windows = data("default").accounts[0].windows.clone();
        let mut grouped = windows[0].clone();
        grouped.scope = Some("opus".to_owned());
        windows.push(grouped);
        assert_eq!(
            readings(&windows, now()),
            "5-hour 77% · Weekly 43% · resets 1h 12m"
        );
    }

    #[test]
    fn rate_limit_wait_counts_down() {
        let later = now() + SignedDuration::from_mins(3);
        let pairs = accounts(&entries(&data("default"), later));
        assert!(pairs.contains(&(
            "Work · Team".to_owned(),
            "Rate limited · retry in 1m".to_owned()
        )));

        let after = now() + SignedDuration::from_mins(10);
        let pairs = accounts(&entries(&data("default"), after));
        assert!(pairs.contains(&("Work · Team".to_owned(), "Rate limited".to_owned())));
    }

    #[test]
    fn asked_refresh_shows_only_on_the_refresh_row() {
        let rows = entries(&data("refreshing"), now());
        assert_eq!(
            header_of(&rows),
            header_of(&entries(&data("default"), now()))
        );
        assert_eq!(refresh_of(&rows), (Some("Refreshing…".to_owned()), false));
    }

    #[test]
    fn quiet_refresh_changes_nothing_on_screen() {
        let quiet = MenuData {
            fetching: true,
            ..data("default")
        };
        assert_eq!(entries(&quiet, now()), entries(&data("default"), now()));
    }

    #[test]
    fn accounts_never_read_say_they_are_loading() {
        let mut fresh = data("single");
        fresh.accounts[0].windows.clear();
        fresh.accounts[0].fetched_at = None;
        assert_eq!(
            accounts(&entries(&fresh, now()))[0].1,
            "No usage reported yet"
        );

        fresh.fetching = true;
        assert_eq!(accounts(&entries(&fresh, now()))[0].1, "Loading…");
    }

    #[test]
    fn single_account_keeps_its_provider_header() {
        let rows = entries(&data("single"), now());
        assert_eq!(
            header_of(&rows),
            ("Tracking 1 account".to_owned(), Dot::Healthy)
        );
        assert!(rows.contains(&section("Claude")));
        assert!(!rows.contains(&section("Codex")));
    }

    #[test]
    fn offline_shows_cached_numbers() {
        let rows = entries(&data("offline"), now());
        assert_eq!(
            header_of(&rows),
            ("Offline · 7 accounts".to_owned(), Dot::Idle)
        );
        let pairs = accounts(&rows);
        assert_eq!(pairs[0].1, "5-hour 77% · Weekly 43% · resets 1h 12m");
        assert_eq!(pairs[1].1, "Session expired — sign in again");
        assert_eq!(
            refresh_of(&rows),
            (Some("Offline · showing 22m-old numbers".to_owned()), true)
        );
    }

    #[test]
    fn empty_state_offers_to_add_an_account() {
        let rows = entries(&data("empty"), now());
        assert_eq!(
            header_of(&rows),
            ("No accounts connected".to_owned(), Dot::Idle)
        );
        assert!(rows.contains(&Entry::Command {
            command: Command::AddAccount,
            subtitle: None,
            enabled: true,
        }));
        assert!(!rows.iter().any(|row| matches!(
            row,
            Entry::Command {
                command: Command::Refresh,
                ..
            }
        )));
    }

    #[test]
    fn busy_menu_groups_three_providers() {
        let rows = entries(&data("busy"), now());
        assert_eq!(header_of(&rows).0, "10 accounts · 3 need attention");
        assert!(rows.contains(&section("Antigravity")));
        assert_eq!(
            accounts(&rows).last().unwrap().1,
            "Needs setup in Antigravity"
        );
    }
}
