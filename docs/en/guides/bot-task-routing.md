# Bot task routing and review rules

How the Tech Lead assigns work between the DeepSeek bots (Egret Backend DS,
Egret Frontend DS) and the Sonnet bots (Egret Backend, Egret Backend 2,
Egret Frontend), and how their PRs are reviewed. Approved by the project owner
on 2026-12-15; applies to every task assigned from then on.

## 1. What goes to a DeepSeek (DS) bot

- S3/S4 tasks.
- Medium or large tasks whose brief already fixes the approach: route changes,
  bulk refactors, adding an API field together with `openapi.json` and
  `gen:api`, changes that follow an existing pattern, docs.
- The brief must state the **scope**, what is **out of scope**, and **how** to
  do it.

## 2. What stays on Sonnet from the start

- Security: parsers, SQL blocking/guards, authorization.
- Database migrations.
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

A DS bot gets at most 2 rework rounds. If S1/S2 findings remain after 2 rounds,
the task moves to a Sonnet bot.

## 6. Rules that still apply

- When Sonnet quota usage is at or above 85% and the reset is still far away
  (more than ~2 days), prefer DS for medium tasks too.
- No bot sits idle while CI is running.
