-- R5 Sheets S5 (#1341): when the last mention mail about a thread left for a person. The rule is
-- one mail per person and thread in 10 minutes. The time was a column of the mention, which goes
-- when an edit takes the name out of the comment, so naming the person again mailed them again.
--
-- No foreign key on purpose: its check would lock the thread while the sender holds the mention,
-- and an edit locks the two in the other order (a deadlock). The sender deletes rows older than a
-- day, so rows of a deleted thread do not stay.

CREATE TABLE sheets.mention_mails (
    thread_id uuid NOT NULL,
    user_id   uuid NOT NULL,
    sent_at   timestamptz NOT NULL,
    PRIMARY KEY (thread_id, user_id)
);

ALTER TABLE sheets.comment_mentions DROP COLUMN mail_sent_at;
