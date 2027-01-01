-- What a dbt project's pull requests are tied to on the git host. Both stay when the connection
-- is removed.
--   host_repo_id: the host's own id of the repository, which a rename or transfer keeps.
--   pr_api_host:  the API host of the connection, as host[:port].
ALTER TABLE dbt.projects
    ADD COLUMN host_repo_id bigint,
    ADD COLUMN pr_api_host  text;

-- A connected project: from the connection. A stored base URL is already lower case and without
-- a default port; only a trailing dot is left to drop.
UPDATE dbt.projects p
   SET pr_api_host = CASE
           WHEN h.api_base_url IS NULL THEN 'api.github.com'
           ELSE regexp_replace(
                    lower(substring(h.api_base_url FROM '^[A-Za-z]+://([^/?#]+)')),
                    '\.(?=(:[0-9]+)?$)', '')
       END
  FROM dbt.git_hosts h
 WHERE h.project_id = p.id;

-- A disconnected project with pull requests: from the web address of the newest one.
UPDATE dbt.projects p
   SET pr_api_host = CASE
           WHEN w.host = 'github.com' THEN 'api.github.com'
           WHEN w.host LIKE '%.ghe.com' THEN 'api.' || w.host
           ELSE w.host
       END
  FROM (
      SELECT DISTINCT ON (project_id) project_id,
             lower(substring(host_url FROM '^[A-Za-z]+://([^/?#]+)')) AS host
        FROM dbt.change_requests
       ORDER BY project_id, number DESC
  ) w
 WHERE w.project_id = p.id AND p.pr_api_host IS NULL AND w.host IS NOT NULL;
