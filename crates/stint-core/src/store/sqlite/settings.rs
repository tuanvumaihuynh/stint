use rusqlite::{Connection, OptionalExtension, params};

use crate::account::ProviderId;
use crate::error::StoreError;

// Provider names in order, comma-separated, such as "codex,claude,antigravity".
const PROVIDER_ORDER: &str = "provider_order";

const SELECT: &str = "SELECT value FROM settings WHERE key = ?1";

const UPSERT: &str = "
    INSERT INTO settings (key, value) VALUES (?1, ?2)
    ON CONFLICT (key) DO UPDATE SET value = excluded.value";

pub(super) fn get(conn: &Connection, key: &str) -> Result<Option<String>, StoreError> {
    let mut select = conn.prepare_cached(SELECT)?;
    let value = select.query_row([key], |row| row.get(0)).optional()?;
    Ok(value)
}

pub(super) fn set(conn: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
    conn.prepare_cached(UPSERT)?.execute(params![key, value])?;
    Ok(())
}

/// The saved provider order, then any provider it leaves out in the default order. Unknown
/// names, such as those of a newer version, are skipped.
pub(super) fn provider_order(conn: &Connection) -> Result<Vec<ProviderId>, StoreError> {
    let stored = get(conn, PROVIDER_ORDER)?.unwrap_or_default();
    let mut order: Vec<ProviderId> = Vec::with_capacity(ProviderId::ALL.len());
    let saved = stored.split(',').filter_map(|name| name.parse().ok());
    for provider in saved.chain(ProviderId::ALL) {
        if !order.contains(&provider) {
            order.push(provider);
        }
    }
    Ok(order)
}

pub(super) fn set_provider_order(
    conn: &Connection,
    order: &[ProviderId],
) -> Result<(), StoreError> {
    let names: Vec<&str> = order.iter().map(|provider| provider.as_str()).collect();
    set(conn, PROVIDER_ORDER, &names.join(","))
}

#[cfg(test)]
mod tests {
    use super::super::tests::store;
    use super::PROVIDER_ORDER;
    use crate::account::ProviderId;
    use crate::store::QuotaStore;

    #[test]
    fn provider_order_defaults_and_fills_in_missing_providers() {
        let mut store = store();
        assert_eq!(store.provider_order().unwrap(), ProviderId::ALL);

        store
            .set_provider_order(&[ProviderId::Antigravity, ProviderId::Claude])
            .unwrap();
        assert_eq!(
            store.provider_order().unwrap(),
            [
                ProviderId::Antigravity,
                ProviderId::Claude,
                ProviderId::Codex
            ]
        );

        store
            .set_setting(PROVIDER_ORDER, "openai,codex,codex")
            .unwrap();
        assert_eq!(
            store.provider_order().unwrap(),
            [
                ProviderId::Codex,
                ProviderId::Claude,
                ProviderId::Antigravity
            ]
        );
    }

    #[test]
    fn settings_start_unset_and_keep_the_last_value() {
        let mut store = store();
        assert_eq!(store.setting("refresh_minutes").unwrap(), None);
        store.set_setting("refresh_minutes", "5").unwrap();
        store.set_setting("refresh_minutes", "10").unwrap();
        assert_eq!(
            store.setting("refresh_minutes").unwrap().as_deref(),
            Some("10")
        );
    }
}
