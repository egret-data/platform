# Sheets e2e stack (E2E ONLY)

A running egret for the browser tests of Sheets, with what the demo stack cannot give them safely: its own
containers, ports and volumes, and a Trino that really masks columns and filters rows. Public development
credentials only.

```sh
just sheets-e2e-start       # containers, engine, people, rights, table, workbook; then checks what each person sees
just sheets-e2e-test        # the browser tests (needs the packages of frontend/), then the search below
just sheets-e2e-no-values   # no seeded value in the audit log or the server log
just sheets-e2e-stop        # removes all of it, the volumes included
```

`start` can be repeated: it keeps the stack, puts back rights that a test changed, and makes the workbook again
(with a new id). `stop` can be repeated too, and works after a start that failed.

| Setting | Meaning |
|---|---|
| `SHEETS_E2E_BIN=/path/egret` | Use this binary (Linux, glibc 2.41 or older) instead of building the backend image |
| `SHEETS_E2E_BIN_IMAGE` | Image that binary runs in; default `debian:trixie-slim`. For a binary built on a newer system, for example `ubuntu:26.04` |
| `SHEETS_E2E_DIST=/path/dist` | Use this `frontend/dist` instead of building the frontend image |
| `SHEETS_E2E_JOBS` | Compilers at a time when it builds the backend image (4) |
| `SHEETS_E2E_WORKERS` | Browser tests at a time (4) |
| `SHEETS_E2E_UI=0` | No web app: API tests, or your own Vite server |
| `SHEETS_E2E_PORT`, `SHEETS_E2E_API_PORT` | Web app (28181) and API (28182), on 127.0.0.1 only |
| `SHEETS_E2E_PROJECT`, `SHEETS_E2E_ENGINE` | Compose project (`egret-sheets-e2e`) and engine name (`sheets-e2e-rights`), for a second stack on one machine. The project is `egret-sheets-e2e` or `egret-sheets-e2e-<suffix>`; the scripts refuse any other name |
| `SHEETS_E2E_ENGINE_HEAP` | The engine's Java heap (`3G`). The 1G of a plain engine runs full after one or two runs of the specs |
| `SHEETS_E2E_FIXTURE` | Where the ids go; default `/tmp/egret-sheets-e2e.json` |

The images are built only when they are missing, through `egret-build` where that is installed. After a change of the code:
`docker compose -p egret-sheets-e2e -f deploy/sheets-e2e/docker-compose.yml build`.

The stack does not set `sheets.doc_schema`: its server makes new workbooks in the format the build defaults to (2).

## How long

| | |
|---|---|
| First start, nothing built | About 15 minutes; the backend release build is 12 of them |
| Start when the images are there | About 2 minutes |
| The tests (58, four at a time) | About 1 minute on an idle machine, several on a busy one |

## A busy machine

The specs wait for real calculations. While something else is compiling on the same machine, some of them fail with
`sheet_eval_timeout` (503), `too_many_exports` (429) or a wait that ran out. Run them on an idle machine, or with
`SHEETS_E2E_WORKERS=2`, before you read a failure as a fault.

## People

Password `Sheets-rights-1!`; sign in by e-mail.

| E-mail | Role | Sees |
|---|---|---|
| `sheets_all@egret.local` | `ws_editor`, owns the workbook | All 60,000 rows, nothing masked |
| `sheets_masked@egret.local` | `ws_editor` | All rows; `salary` is empty, `email` shows its last 4 characters |
| `sheets_north@egret.local` | `ws_editor` | The 15,000 rows with `region = 'north'` |
| `sheets_noexport@egret.local` | `sheets_no_export`: may edit, has no `sheet:export` | All rows; an extract answers `403 extract_forbidden` |

The platform admin is `admin@egret.local` / `Admin12345!`.

## Table `sheets_lake.hr.staff`

`id bigint` (1 to 60,000), `region`, `email`, `salary decimal(12,2)`, `hours`, `status`, `hired_on`. Region by `id % 4`: 0 north,
1 east, 2 south, 3 west. Salaries of the north are 50,000 to 70,000, the others 30,000 to 100,000, so a colour scale has other ends
for the person with the row filter. The e-mail addresses (`mark-000001@example.com`) are the markers of `sheets-e2e-no-values`.

## Workbook "Sheets e2e: rights"

| Tab (key) | Holds |
|---|---|
| Staff (`staff1`) | Table `staff`, all rows, sorted by `id`, which is also its row key. Rules: `t_high` (salary over 80,000), `t_left` (status), `t_scale` (salary). Comments on row 4 (north) and row 5 (east) |
| Pivots (`pivots`) | Pivot `hours` (hours by region) and `pay` (salary by region), rule `p_pay` over the cells of `pay` |
| Cells (`cells`) | One rule each: number, text, custom formula, scale; alternating colours; a comment on B2 |
| Extract (`extract`) | Table `few` (`id <= 40`) and its rows as linked cells from J1, extracted by `sheets_all` |

The ids, the people and what each of them saw at the end of the start are in the fixture file:
`base_url`, `workbook_id`, `tabs`, `objects`, `users.masked.sees.masked`, and so on.

## The tests

`frontend/tests/e2e/sheets-rights-*-real.spec.ts`, not run in CI. `just sheets-e2e-test -g sheets_north` runs a part of them. Each test
makes its own workbook, or only reads the one above.

| Spec | Checks, for each person |
|---|---|
| `sheets-rights-table` | A table: values, sort, filter, counts, sums, copy; a pivot and the rows behind a value; formulas over both; colours through the API |
| `sheets-rights-files` | Extracts, made and updated; CSV and Excel against the screen; the rows of connected tables in the file of their sheet, each compared with the seeded ones; comments and mentions; refusals for `sheets_noexport` |
| `sheets-rights-look` | Two people open every tab by mouse, keys, list, name box, reload and link: nobody takes control, nothing is saved |
| `sheets-rights-colours` | Conditional formatting in a table and in cells: a rule on a masked column colours nothing, its two ends of a scale included; a scale ends at the values the person has |
| `sheets-rights-charts` | `sheets_all` makes, moves, sizes, restacks and changes charts while `sheets_masked` or `sheets_north` watches: values, tooltips, **Show data** and every text painted on a canvas. |
| `sheets-rights-live` | `sheets_all` edits while `sheets_masked` or `sheets_north` watches: every answer, the live stream and the page are searched for seeded values |

## Co-editing live tests (`sheets-coedit-live.spec.ts`, T17)

Opt-in, and it needs a stack built from the **switch-on** code: the backend with `coedit::READY = true` and a
`frontend/dist` with the co-editing screens. Point `SHEETS_E2E_BIN` / `SHEETS_E2E_DIST` at those builds, or rebuild the
images (`docker compose -p egret-sheets-e2e -f deploy/sheets-e2e/docker-compose.yml build`) from the switch-on branch.

```sh
just sheets-e2e-coedit
```

That runs `start.sh` (idempotent) and then `test-coedit.sh`, which sets `EGRET_E2E_SHEETS_RIGHTS` and
`EGRET_E2E_SHEETS_COEDIT=1` and runs `tests/e2e/sheets-coedit-live.spec.ts`. The spec turns `sheets.coedit` on as the
admin for the run and puts the previous value back afterwards; it invents one user refused at the table source
(`sheets_coedit_refused_*@egret.local`) and deletes it when done. It covers two and three browsers typing, an insert above
a waiting write, the same cell, undo that skips another person's cell, deleting a sheet someone is on, restoring a
version, offline and back, reload with unsent work, keyboard-only use, axe, and a leak check of the answers, raw stream
and page for three people plus the refused source.

## From format 1 to 2, and back

`deploy/sheets-e2e/upgrade.sh` runs `sheets-schema2-upgrade-real.spec.ts`: a workbook the previous release made, met by a viewer, an
editor, two people, a tab from before, a dashboard tile, a schedule, an export and a restored version, on the previous release, the new
server and a new server set back to 1, over one database. It needs a binary and a `frontend/dist` of the previous release; the
head of the script says how to name them. When the new release added migrations, also set `SHEETS_E2E_OLD_SCHEMA` to the previous
release's last one: an old program does not start on a newer database, so this stands for a replica that was up before the upgrade.

## The older specs

`deploy/sheets-e2e/older.sh seed.sh`, `seed-s3.sh` and `seed-10m-s3.sh` put the data of `deploy/demo/sheets-e2e` on this stack, on
engines of their own. Then run, from `frontend/`, with `EGRET_E2E_BASE_URL` set to the web app:

| Specs | Setting |
|---|---|
| `sheets-s2-real` | `EGRET_E2E_SHEETS_S2=1 EGRET_E2E_SHEETS_S2_DATABASE=sheets-e2e-older` |
| `sheets-s3-*` (run `seed-s3.sh` again before `sheets-s3-exit`: it adds rows) | `EGRET_E2E_SHEETS_S3=1`, and `EGRET_E2E_SHEETS_S3_SEED_DIR` naming a folder with scripts that call `older.sh` |
| `sheets-g7a-real`, `sheets-s5-lease-real`, `sheets-s5-collab` | `EGRET_E2E_SHEETS_G7A=1`, `EGRET_E2E_SHEETS_S5_REAL=1`, `EGRET_E2E_SHEETS_S5=1` |
| `sheets-g3-real`, `sheets-objects-real` | See their heads: a Trino without a password that egret reaches on 127.0.0.1 |

## Not in this stack

Keycloak, mail, the PDF renderer and Data Apps. Dashboard PDFs still need the demo stack; a scheduled refresh runs in `upgrade.sh`.
Trino asks egret for new rules every 30 seconds, so a test that changes a rule has to wait for it.
