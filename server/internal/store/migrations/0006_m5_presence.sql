-- F024: last seen is account-wide and off by default. Store only a UTC day,
-- and only while opted in; never use the devices' exact maintenance timestamps.
ALTER TABLE accounts ADD COLUMN last_seen_sharing INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN last_active_day INTEGER;
