CREATE TABLE telegram_settings (
   id INTEGER PRIMARY KEY CHECK(id = 1),
   enabled INTEGER NOT NULL DEFAULT 0,
   weekday INTEGER NOT NULL DEFAULT 6 CHECK(weekday BETWEEN 1 AND 7),
   time TEXT NOT NULL DEFAULT '09:00',
   timezone TEXT,
   chat_id INTEGER, chat_name TEXT, secret_id TEXT,
   changed_at INTEGER NOT NULL DEFAULT 0,
   version INTEGER NOT NULL DEFAULT 0
);

INSERT INTO telegram_settings(id) VALUES(1);

CREATE TABLE telegram_deliveries (
   workweek_start TEXT PRIMARY KEY NOT NULL,
   config_version INTEGER NOT NULL,
   status TEXT NOT NULL CHECK(status IN ('sending','sent','retry','uncertain','rejected','skipped')),
   attempts INTEGER NOT NULL,
   next_attempt_at INTEGER,
   updated_at INTEGER NOT NULL,
   detail TEXT
);
