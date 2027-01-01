-- The repository under the stored name answered with another host id than the one the project
-- holds (deleted and made again, or the name taken by another one). Set while nothing is written
-- from it; cleared when the held id answers again.
ALTER TABLE dbt.git_hosts ADD COLUMN repo_mismatch_at timestamptz;
