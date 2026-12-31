-- A file snapshot is kept under a head only when the host had that head before and after the
-- fetch. Earlier rows carry no such proof: they are read again on next use.
ALTER TABLE dbt.cr_snapshots ADD COLUMN verified boolean NOT NULL DEFAULT false;
