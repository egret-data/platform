-- What a release contains (A10 spec section 6): the merged pull requests whose commit is part of
-- the release, and which pull request reverts which. No row is filled here: release creation
-- and a worker fill them.
CREATE TABLE dbt.release_contents (
  release_id      uuid PRIMARY KEY,
  project_id      uuid NOT NULL,
  change_requests uuid[],                          -- NULL: never read. Cumulative
  state           text NOT NULL CHECK (state IN ('due','ready','failed')),
  reason          text CHECK (reason IN ('unreachable','commit_gone','history_too_long')),
  marks           integer NOT NULL DEFAULT 0,      -- +1 each time a merge makes the set old
  tries           smallint NOT NULL DEFAULT 0 CHECK (tries BETWEEN 0 AND 5),
  next_at         timestamptz,
  claim_token     uuid,
  lease_until     timestamptz,
  computed_at     timestamptz,
  FOREIGN KEY (release_id, project_id) REFERENCES dbt.releases (id, project_id) ON DELETE CASCADE,
  CHECK ((claim_token IS NULL) = (lease_until IS NULL)),
  CHECK ((change_requests IS NULL) = (computed_at IS NULL)),
  CHECK (state <> 'ready' OR change_requests IS NOT NULL),
  CHECK ((state = 'failed') = (reason IS NOT NULL)),
  CHECK (state <> 'due' OR next_at IS NOT NULL)
);
CREATE INDEX dbt_release_contents_due ON dbt.release_contents (next_at) WHERE state <> 'ready';
CREATE INDEX dbt_release_contents_project ON dbt.release_contents (project_id);

CREATE TABLE dbt.change_request_reverts (          -- this pull request reverts that one
  change_request_id uuid NOT NULL,
  reverts_id        uuid NOT NULL,
  project_id        uuid NOT NULL,
  PRIMARY KEY (change_request_id, reverts_id),
  FOREIGN KEY (change_request_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE,
  FOREIGN KEY (reverts_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE,
  CHECK (change_request_id <> reverts_id)
);
CREATE INDEX dbt_change_request_reverts_of ON dbt.change_request_reverts (project_id, reverts_id);

-- Pull requests stored before reverts were read, whose description may name one: the worker reads
-- each once and takes it off.
CREATE TABLE dbt.revert_reads (
  change_request_id uuid PRIMARY KEY REFERENCES dbt.change_requests (id) ON DELETE CASCADE
);
INSERT INTO dbt.revert_reads (change_request_id)
  SELECT id FROM dbt.change_requests
  WHERE status IN ('open','merged') AND description ILIKE '%reverts%';
