# Questions for K-5 and K-6 from the Egret screens

Source: programme spec section 7 (rows Grid, Graph, Logs) and plan Tasks 7 and 8. "Seen" means read
in the OpenAPI file inside the spike image (`apache-airflow` 3.4.1,
`airflow/api_fastapi/core_api/openapi/v2-rest-api-generated.yaml`). No request was sent to a running
Airflow.

## Seen in the API file

- `[api] maximum_page_limit` is 100 in the image's default configuration
  (`airflow config get-value api maximum_page_limit`).
- `TaskResponse` has `downstream_task_ids` and `is_mapped`, and no task group field.
- `TaskInstanceResponse` has no `updated_at` field, although the GET list filters on `updated_at_*`.
- The body of `POST .../taskInstances/list` has `dag_run_ids`, `page_offset` and `page_limit`, and no
  `updated_at_*` or `task_group_id`. The GET list has both, and a `cursor`.
- `GET .../logs/{try_number}` takes `full_content`, `token` and `map_index`, and answers with
  `content` and `continuation_token`.

## K-5: grid

1. 25 runs of 600 tasks are 15,000 task instances: 150 calls at 100 per page. Task 7 passes only with
   10 calls or fewer. Does the batch list apply the same cap? If it does, is the answer a higher
   `maximum_page_limit` for our instances, or the grid served from the projection?
2. Do offset pages stay stable while a run is changing, or is `cursor` needed (GET list only)?
3. Can one GET call cover many runs (`~` as the run id), so that filters and `cursor` apply to all?
4. Are mapped tasks one row per `map_index`? How many rows does a large mapped task add?

## K-5: graph

5. Without a group field, which Cosmos ids does the prefix rule get wrong (`prefix_group_id=False`,
   dots in ids)? Is a group's own up- and downstream edge ever lost?
6. `/dags/{id}/tasks` takes no version. How does the screen learn that a run's version differs from
   the current one: `dag_version` on each task instance, or on the run?
7. How large is the answer for 1,000 tasks, given `params`, `doc_md` and `template_fields` on each?
   There is no field selection in the parameters.

## K-5: following a run

8. `updated_at_gte` filters, but the answer carries no `updated_at`. Which time does Egret keep as the
   watermark: its own request time with an overlap? Which clock skew loses a change?
9. Does a change of `note`, a clear or a new try move `updated_at`? Do rows removed by a clear or a
   remap show at all?

## K-6: logs

10. What does `continuation_token` mean for a running task: does the same token return only new
    lines, and how does the client know the log has ended?
11. How large is one page, and can the client ask for the last part first (a 50 MB log)?
12. Is `content` structured (`timestamp`, `event`) for both live and stored logs, or plain text for
    some sources? Which `Accept` value gives which?
13. After the pod is gone and before the upload is readable, what does the call return: an error, an
    empty page or a message inside `content`? The screen must not show "no log" as final.
14. Do earlier tries and mapped instances stay readable after a clear?
15. Which secrets are masked in the returned text, and by which component?
