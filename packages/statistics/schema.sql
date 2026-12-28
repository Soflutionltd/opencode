-- One row for each computer and day it was used. `mac` is the digest of a random name only that
-- computer has. Nothing here says who or where it is.
CREATE TABLE IF NOT EXISTS report (
  mac TEXT NOT NULL,
  day TEXT NOT NULL,
  version TEXT NOT NULL,
  body TEXT NOT NULL,
  PRIMARY KEY (mac, day)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS report_day ON report (day);
-- The first day of each computer, which outlives its old reports.
CREATE TABLE IF NOT EXISTS mac (
  mac TEXT PRIMARY KEY,
  first TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS mac_first ON mac (first);
