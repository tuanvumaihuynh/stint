use jiff::Timestamp;
use std::collections::HashMap;
use stint_core::{
    AccountId, ProviderId, QuotaSnapshot, QuotaStore, QuotaWindow, SqliteStore, StoreError,
};
use stint_providers::{Accounts, ProviderError};

use crate::mock;

/// Why an account's numbers could not be refreshed, in the terms the menu shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FetchError {
    NotSignedIn,
    SessionExpired,
    /// The provider asked to wait; `retry_at` is when that wait ends, if it said.
    RateLimited {
        retry_at: Option<Timestamp>,
    },
    Offline,
    /// The provider needs the account set up in its own app before it shares quota.
    NeedsSetup,
    /// The provider's CLI, which reads the account, is not installed.
    CliMissing,
}

/// One tracked account and its last known quota. A failed refresh keeps the old windows.
#[derive(Debug, Clone)]
pub(crate) struct AccountQuota {
    pub(crate) id: AccountId,
    pub(crate) provider: ProviderId,
    /// The nickname given when the account was added, such as "Personal".
    pub(crate) name: String,
    pub(crate) email: Option<String>,
    /// The subscription, such as "Max 5x", when known.
    pub(crate) plan: Option<String>,
    /// Whether the status menu lists the account.
    pub(crate) shown_in_menu: bool,
    pub(crate) windows: Vec<QuotaWindow>,
    pub(crate) fetched_at: Option<Timestamp>,
    pub(crate) error: Option<FetchError>,
}

/// Why a new order was not saved.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OrderError {
    /// Accounts were added or removed since the order was read.
    #[error("the accounts changed")]
    Stale,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Where the accounts come from.
pub(crate) enum Source {
    /// Accounts added in Stint: their stored snapshots, refreshed from the providers.
    Store(SqliteStore),
    /// Made-up accounts for development, picked by scenario name.
    Mock(String),
}

/// Every tracked account and whether a refresh is running.
pub(crate) struct QuotaState {
    /// In the saved order: grouped by provider in `providers` order.
    pub(crate) accounts: Vec<AccountQuota>,
    /// Every provider in the saved order, including those without accounts.
    pub(crate) providers: Vec<ProviderId>,
    pub(crate) refreshing: bool,
    source: Source,
    // Why each account's last refresh failed; cleared by its next success.
    errors: HashMap<AccountId, FetchError>,
}

/// What a refresh has to do after [`QuotaState::begin_refresh`].
pub(crate) enum Refresh {
    /// One is already running.
    Busy,
    /// There was nothing to fetch; the accounts were reloaded.
    Reloaded,
    /// Pretend to fetch, then call [`QuotaState::finish_mock`].
    Mock,
    /// Fetch these accounts, then call [`QuotaState::apply`].
    Fetch { jobs: Vec<Job> },
}

/// One account a refresh reads.
pub(crate) struct Job {
    pub(crate) id: AccountId,
    /// Names the Keychain item that holds the account's login.
    pub(crate) key: String,
    /// Whether to read the plan too: Antigravity quota reads leave it out, so an
    /// Antigravity account without one asks agy for it.
    pub(crate) wants_plan: bool,
}

pub(crate) type FetchResult = Result<Vec<QuotaWindow>, ProviderError>;

/// What a refresh read for one account.
pub(crate) struct Fetched {
    pub(crate) id: AccountId,
    pub(crate) quota: FetchResult,
    /// The plan, when the job wanted it and the provider said.
    pub(crate) plan: Option<String>,
}

impl QuotaState {
    pub(crate) fn new(source: Source) -> Self {
        let errors = HashMap::new();
        let accounts = load(&source, &errors, Timestamp::now());
        let providers = provider_order(&source);
        let refreshing = false;
        Self {
            accounts,
            providers,
            refreshing,
            source,
            errors,
        }
    }

    /// The database, unless the accounts are made up.
    pub(crate) fn store_mut(&mut self) -> Option<&mut SqliteStore> {
        match &mut self.source {
            Source::Store(store) => Some(store),
            Source::Mock(_) => None,
        }
    }

    /// Forgets why an account last failed, once it has a new login.
    pub(crate) fn forget_error(&mut self, id: AccountId) {
        self.errors.remove(&id);
    }

    /// Rereads the accounts after the database changed. Made-up accounts keep their edits.
    pub(crate) fn reload(&mut self) {
        let Source::Store(store) = &self.source else {
            return;
        };
        let ids: Vec<AccountId> = store
            .accounts()
            .map_or_default(|accounts| accounts.into_iter().map(|a| a.id).collect());
        // Forget failures of removed accounts.
        self.errors.retain(|id, _| ids.contains(id));
        self.accounts = stored(store, &self.errors);
        self.providers = provider_order(&self.source);
    }

    /// Saves a new order: `providers` first, then any it leaves out in their old order, and
    /// within each provider its accounts as they come in `ids`. `ids` must name every
    /// account, so a list from before an account was added or removed is refused.
    pub(crate) fn set_order(
        &mut self,
        providers: &[ProviderId],
        ids: &[AccountId],
    ) -> Result<(), OrderError> {
        let mut known: Vec<AccountId> = self.accounts.iter().map(|a| a.id).collect();
        let mut given = ids.to_vec();
        known.sort_unstable();
        given.sort_unstable();
        if known != given {
            return Err(OrderError::Stale);
        }

        let mut order = providers.to_vec();
        for provider in &self.providers {
            if !order.contains(provider) {
                order.push(*provider);
            }
        }
        if let Source::Store(store) = &mut self.source {
            store.set_provider_order(&order)?;
            store.set_account_order(ids)?;
        }

        let rank = |account: &AccountQuota| {
            let provider = order.iter().position(|p| *p == account.provider);
            (provider, ids.iter().position(|id| *id == account.id))
        };
        self.accounts.sort_by_key(rank);
        self.providers = order;
        Ok(())
    }

    /// Marks a refresh as running and says what it has to fetch. A refresh already
    /// running is not restarted.
    pub(crate) fn begin_refresh(&mut self) -> Refresh {
        if self.refreshing {
            return Refresh::Busy;
        }
        let jobs = match &self.source {
            Source::Mock(_) => {
                self.refreshing = true;
                return Refresh::Mock;
            }
            Source::Store(store) => match store.accounts() {
                Ok(profiles) => profiles
                    .into_iter()
                    .map(|profile| Job {
                        id: profile.id,
                        wants_plan: profile.provider == ProviderId::Antigravity
                            && profile.plan.is_none(),
                        key: profile.credential_key,
                    })
                    .collect::<Vec<_>>(),
                Err(err) => {
                    eprintln!("stint: read accounts: {err}");
                    return Refresh::Reloaded;
                }
            },
        };
        if jobs.is_empty() {
            self.accounts = load(&self.source, &self.errors, Timestamp::now());
            return Refresh::Reloaded;
        }
        self.refreshing = true;
        Refresh::Fetch { jobs }
    }

    /// Ends a mock refresh: every account without an error is fresh again.
    pub(crate) fn finish_mock(&mut self, now: Timestamp) {
        for account in &mut self.accounts {
            if account.error.is_none() {
                account.fetched_at = Some(now);
            }
        }
        self.refreshing = false;
    }

    /// Stores fresh numbers and remembers failures, then reloads the accounts.
    pub(crate) fn apply(&mut self, results: Vec<Fetched>, now: Timestamp) {
        self.refreshing = false;
        let Source::Store(store) = &mut self.source else {
            return;
        };
        for Fetched { id, quota, plan } in results {
            if let Some(plan) = plan {
                save_plan(store, id, &plan);
            }
            match quota {
                Ok(windows) => {
                    self.errors.remove(&id);
                    let snapshot = QuotaSnapshot {
                        account_id: id,
                        fetched_at: now,
                        windows,
                    };
                    if let Err(err) = store.record_snapshot(&snapshot) {
                        eprintln!("stint: save account {id} usage: {err}");
                    }
                }
                Err(err) => {
                    eprintln!("stint: refresh account {id}: {err}");
                    self.errors.insert(id, fetch_error(&err, now));
                }
            }
        }
        self.accounts = load(&self.source, &self.errors, now);
    }
}

/// Fetches each account in turn, and the plan of those that want it once their quota
/// read succeeds. A failed plan read only leaves the plan unknown.
pub(crate) async fn fetch_all(accounts: &Accounts, jobs: Vec<Job>) -> Vec<Fetched> {
    let mut results = Vec::with_capacity(jobs.len());
    for Job {
        id,
        key,
        wants_plan,
    } in jobs
    {
        let quota = accounts.fetch(&key).await;
        let plan = if wants_plan && quota.is_ok() {
            accounts.plan(&key).await.unwrap_or_else(|err| {
                eprintln!("stint: read account {id} plan: {err}");
                None
            })
        } else {
            None
        };
        results.push(Fetched { id, quota, plan });
    }
    results
}

/// Saves a plan read during a refresh, keeping the account's email.
fn save_plan(store: &mut SqliteStore, id: AccountId, plan: &str) {
    let email = match store.accounts() {
        Ok(accounts) => match accounts.into_iter().find(|account| account.id == id) {
            Some(account) => account.email,
            // Removed while the refresh ran.
            None => return,
        },
        Err(err) => {
            eprintln!("stint: read accounts: {err}");
            return;
        }
    };
    if let Err(err) = store.set_account_login(id, email.as_deref(), Some(plan)) {
        eprintln!("stint: save account {id} plan: {err}");
    }
}

/// How the menu reports a failed refresh.
fn fetch_error(err: &ProviderError, now: Timestamp) -> FetchError {
    match err {
        ProviderError::AuthMissing => FetchError::NotSignedIn,
        ProviderError::SignInExpired => FetchError::SessionExpired,
        ProviderError::RateLimited { retry_after } => FetchError::RateLimited {
            retry_at: retry_after.map(|wait| now + wait),
        },
        ProviderError::AccountSetup(_) => FetchError::NeedsSetup,
        ProviderError::CliMissing(_) => FetchError::CliMissing,
        // Anything else is retried on the next refresh, like an unreachable provider.
        _ => FetchError::Offline,
    }
}

fn load(
    source: &Source,
    errors: &HashMap<AccountId, FetchError>,
    now: Timestamp,
) -> Vec<AccountQuota> {
    match source {
        Source::Store(store) => stored(store, errors),
        Source::Mock(scenario) => mock::scenario(scenario, now).unwrap_or_default(),
    }
}

/// The saved provider order; made-up accounts use the default one.
fn provider_order(source: &Source) -> Vec<ProviderId> {
    let Source::Store(store) = source else {
        return ProviderId::ALL.to_vec();
    };
    store.provider_order().unwrap_or_else(|err| {
        eprintln!("stint: read the provider order: {err}");
        ProviderId::ALL.to_vec()
    })
}

/// The stored accounts with their last snapshots and refresh failures.
fn stored(store: &SqliteStore, errors: &HashMap<AccountId, FetchError>) -> Vec<AccountQuota> {
    let accounts = match store.accounts() {
        Ok(accounts) => accounts,
        Err(err) => {
            eprintln!("stint: read accounts: {err}");
            return Vec::new();
        }
    };
    accounts
        .into_iter()
        .map(|account| {
            let (windows, fetched_at) = match store.latest_snapshot(account.id) {
                Ok(Some(snapshot)) => (snapshot.windows, Some(snapshot.fetched_at)),
                _ => (Vec::new(), None),
            };
            AccountQuota {
                id: account.id,
                provider: account.provider,
                name: account.label,
                email: account.email,
                plan: account.plan,
                shown_in_menu: account.shown_in_menu,
                windows,
                fetched_at,
                error: errors.get(&account.id).cloned(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    fn ids(state: &QuotaState) -> Vec<i64> {
        state.accounts.iter().map(|a| a.id.get()).collect()
    }

    fn order(ids: &[i64]) -> Vec<AccountId> {
        ids.iter().copied().map(AccountId::new).collect()
    }

    #[test]
    fn made_up_accounts_take_a_new_order() {
        let mut state = QuotaState::new(Source::Mock("default".into()));
        // Claude 1-3, Codex 4-6, Antigravity 7.
        assert_eq!(ids(&state), [1, 2, 3, 4, 5, 6, 7]);
        state
            .set_order(&[ProviderId::Codex], &order(&[6, 4, 5, 3, 1, 2, 7]))
            .unwrap();
        assert_eq!(
            state.providers,
            [
                ProviderId::Codex,
                ProviderId::Claude,
                ProviderId::Antigravity
            ]
        );
        assert_eq!(ids(&state), [6, 4, 5, 3, 1, 2, 7]);
    }

    #[test]
    fn an_order_missing_an_account_is_refused() {
        let mut state = QuotaState::new(Source::Mock("default".into()));
        assert!(matches!(
            state.set_order(&ProviderId::ALL, &order(&[1, 2, 3, 4, 5, 6])),
            Err(OrderError::Stale)
        ));
        assert!(matches!(
            state.set_order(&ProviderId::ALL, &order(&[1, 2, 3, 4, 5, 6, 99])),
            Err(OrderError::Stale)
        ));
        assert_eq!(ids(&state), [1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn stored_order_survives_a_reload() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        for (provider, label) in [(ProviderId::Claude, "a"), (ProviderId::Codex, "b")] {
            let account = stint_core::NewAccount {
                provider,
                label: label.into(),
                email: None,
                plan: None,
                credential_key: label.into(),
            };
            store.insert_account(&account, Timestamp::now()).unwrap();
        }
        let mut state = QuotaState::new(Source::Store(store));
        state
            .set_order(&[ProviderId::Codex], &order(&[2, 1]))
            .unwrap();
        state.reload();
        assert_eq!(state.providers[0], ProviderId::Codex);
        assert_eq!(ids(&state), [2, 1]);
    }

    #[test]
    fn only_antigravity_accounts_without_a_plan_want_one() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        for (provider, label, plan) in [
            (ProviderId::Antigravity, "a", None),
            (ProviderId::Antigravity, "b", Some("Google AI Pro")),
            (ProviderId::Claude, "c", None),
        ] {
            let account = stint_core::NewAccount {
                provider,
                label: label.into(),
                email: None,
                plan: plan.map(Into::into),
                credential_key: label.into(),
            };
            store.insert_account(&account, Timestamp::now()).unwrap();
        }
        let mut state = QuotaState::new(Source::Store(store));
        let Refresh::Fetch { jobs } = state.begin_refresh() else {
            panic!("expected a fetch");
        };
        let mut wanted: Vec<_> = jobs
            .iter()
            .map(|job| (job.key.as_str(), job.wants_plan))
            .collect();
        wanted.sort_unstable();
        assert_eq!(wanted, [("a", true), ("b", false), ("c", false)]);
    }

    #[test]
    fn a_plan_read_in_a_refresh_is_saved_with_the_email_kept() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let account = stint_core::NewAccount {
            provider: ProviderId::Antigravity,
            label: "Personal".into(),
            email: Some("someone@example.com".into()),
            plan: None,
            credential_key: "k".into(),
        };
        let id = store.insert_account(&account, Timestamp::now()).unwrap().id;
        let mut state = QuotaState::new(Source::Store(store));
        let fetched = Fetched {
            id,
            quota: Ok(Vec::new()),
            plan: Some("Google AI Pro".into()),
        };
        state.apply(vec![fetched], Timestamp::now());
        let account = &state.accounts[0];
        assert_eq!(account.plan.as_deref(), Some("Google AI Pro"));
        assert_eq!(account.email.as_deref(), Some("someone@example.com"));
    }

    #[test]
    fn provider_errors_map_to_menu_states() {
        let now: Timestamp = "2026-11-26T10:00:00Z".parse().unwrap();
        assert_eq!(
            fetch_error(&ProviderError::AuthMissing, now),
            FetchError::NotSignedIn
        );
        assert_eq!(
            fetch_error(&ProviderError::SignInExpired, now),
            FetchError::SessionExpired
        );
        assert_eq!(
            fetch_error(
                &ProviderError::RateLimited {
                    retry_after: Some(SignedDuration::from_mins(2))
                },
                now
            ),
            FetchError::RateLimited {
                retry_at: Some(now + SignedDuration::from_mins(2))
            }
        );
        assert_eq!(
            fetch_error(&ProviderError::Status { status: 502 }, now),
            FetchError::Offline
        );
        assert_eq!(
            fetch_error(&ProviderError::CliMissing("agy"), now),
            FetchError::CliMissing
        );
    }
}
