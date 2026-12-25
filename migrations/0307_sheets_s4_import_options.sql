-- R5 Sheets S4 B6: the CSV reading chosen in the last preview of an upload (spec §5.1, §5.2).
-- `ImportCommit` carries no encoding or delimiter, so a commit reads the file the way the
-- uploader last previewed it (`GET …/imports/{import}?encoding=&delimiter=`). NULL = detect.
ALTER TABLE sheets.import_uploads
    ADD COLUMN csv_encoding  text,
    ADD COLUMN csv_delimiter text;
