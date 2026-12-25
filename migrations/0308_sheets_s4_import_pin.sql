-- R5 Sheets S4 B6 (QA follow-up): an import commit stores the new tab's content before the
-- client's workbook PUT adds the tab. Until then no version refers to it, so a save by anyone
-- in between would prune it. The commit pins it for 10 minutes; pruning skips pinned content.
-- NULL = not pinned (every content stored by a save).
ALTER TABLE sheets.tab_contents
    ADD COLUMN pinned_until timestamptz;
