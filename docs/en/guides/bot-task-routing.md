# Bot task routing and review rules

How the Tech Lead assigns work between the DeepSeek bots (Egret Backend DS,
Egret Frontend DS) and the Sonnet bots (Egret Backend, Egret Backend 2,
Egret Frontend), and how their PRs are reviewed. Approved by the project owner
on 2026-12-15. The Default workflow below was agreed by the project owner on
2026-12-15 as the default process for all work, and applies to every task
assigned from then on.

## Default workflow

Unless the task is one of the Sonnet-from-the-start exceptions in section 2
below:

1. **The Lead writes the spec and plan** using the superpowers standard:
   `docs/en/specs/<date>-<topic>-design.md` and a matching
   `docs/en/plans/<date>-<topic>.md`.
2. **A DeepSeek bot implements the plan**, one task at a time, with TDD: write
   the failing test, watch it fail, implement, watch it pass, run the
   mutations, then commit.
3. **QA (Sonnet) reviews after every task**, not only once at the end of the
   branch.
4. The task moves to a Sonnet bot **after 2 rework rounds** without passing
   (see section 5 for what "pass" means). The hand-off brief includes the QA
   findings from both rounds and the current commit SHA.

## Plans written for DeepSeek must

- List the edge cases each task must test: keys that share a name in another
  place (for example `params.vars` vs a retry policy), `userEvent.type` typing
  one character at a time, and round-trips starting from YAML a person wrote.
- State the exact location (root, step, retry, ...) whenever a change keys on a
  field name.
- Have the DS bot invent **at least 2 additional mutations** beyond the plan's
  list and prove the tests catch them.
- When two bots work on one feature, fix the shared data format in the spec
  before either starts.

## 1. What goes to a DeepSeek (DS) bot

- S3/S4 tasks.
- Medium or large tasks whose brief already fixes the approach: route changes,
  bulk refactors, adding an API field together with `openapi.json` and
  `gen:api`, changes that follow an existing pattern, docs.
- The brief must state the **scope**, what is **out of scope**, and **how** to
  do it.

## 2. What stays on Sonnet from the start

- Security: parsers, SQL blocking/guards, authorization/permissions.
- Database migrations.
- CI/runner work.
- Designs that span several modules.
- Bugs that are hard to reproduce.

Do not try these on DS first and move them later.

## 3. QA checklist for every DS PR

Every PR written by a DS bot gets a full QA review, no exceptions. QA must:

- [ ] **(a) Negative tests and call-site tests.** Require tests for the cases
  that must be rejected, and tests at the layer that calls the function (not
  only unit tests of the helper).
- [ ] **(b) Check against the real rules.** For PRs touching a parser, SQL
  blocking or authorization, compare the change with the actual lexer or the
  real rule set. CI does not catch these (example: #1208, `--` comment
  handling).
- [ ] **(c) Out-of-brief changes.** Flag any change outside the brief's scope.

## 4. Extra checks by the Lead

- Do not close an issue early (`Closes #N` only when the PR fully resolves it).
- Work out the merge order between related PRs before merging.

## 5. Rework limit

A pass means QA has no S or M finding left; L findings do not block. A DS bot
gets at most 2 rework rounds. If the task has not passed after 2 rework rounds
(an S or M finding is still open), it moves to a Sonnet bot; the hand-off brief
includes the QA findings from both rounds and the current commit SHA. If only L
findings remain, record them as follow-ups; the task does not move to Sonnet.

## 6. Rules that still apply

- When Sonnet quota usage is at or above 85% and the reset is still far away
  (more than ~2 days), prefer DS for medium tasks too.
- No bot sits idle while CI is running.
