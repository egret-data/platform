export interface CsvPreview {
  header: string[];
  rows: string[][];
  /** There were more data rows than `maxRows`. */
  moreRows: boolean;
  /** Some columns past `maxCols` were dropped. */
  moreColumns: boolean;
}

/**
 * The first rows of a CSV (RFC 4180: quoted fields, `""` for a quote, newlines inside quotes) for
 * the seed viewer. It stops reading once `maxRows` data rows are in, so a 100 MB seed costs what
 * its first screen costs.
 */
export function parseCsvPreview(text: string, opts: { maxRows?: number; maxCols?: number } = {}): CsvPreview {
  const maxRows = opts.maxRows ?? 200;
  const maxCols = opts.maxCols ?? 100;
  const records: string[][] = [];
  let field = "";
  let row: string[] = [];
  let quoted = false;
  let any = false;
  let moreRows = false;
  const n = text.length;
  let i = text.charCodeAt(0) === 0xfeff ? 1 : 0; // BOM

  const endRow = (): boolean => {
    row.push(field);
    field = "";
    // A blank line is not a record.
    if (!(row.length === 1 && row[0] === "" && !any)) records.push(row);
    row = [];
    any = false;
    return records.length > maxRows + 1;
  };

  for (; i < n; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i++;
        } else quoted = false;
      } else field += c;
      continue;
    }
    if (c === '"') {
      quoted = true;
      any = true;
    } else if (c === ",") {
      row.push(field);
      field = "";
      any = true;
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      if (endRow()) {
        moreRows = true;
        break;
      }
    } else {
      field += c;
      any = true;
    }
  }
  if (!moreRows && (any || field !== "" || row.length > 0)) {
    if (endRow()) moreRows = true;
  }
  if (records.length > maxRows + 1) {
    records.length = maxRows + 1;
    moreRows = true;
  }

  const [head = [], ...body] = records;
  const width = Math.max(head.length, ...body.map((r) => r.length), 0);
  const cols = Math.min(width, maxCols);
  const fit = (r: string[]) => Array.from({ length: cols }, (_, k) => r[k] ?? "");
  return { header: fit(head), rows: body.map(fit), moreRows, moreColumns: width > maxCols };
}
