-- Where each account sits within its provider, lowest first. Starting from the id keeps
-- the order accounts were added in. The order of the providers themselves is the
-- `provider_order` setting.
ALTER TABLE accounts ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;

UPDATE accounts SET sort_order = id;
