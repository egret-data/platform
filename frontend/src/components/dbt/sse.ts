import type { DbtLogLineDto } from "@/api/generated/model";

/**
 * Read `text/event-stream` into log lines. Each event's `data:` is a JSON
 * `{seq, ts, level, message}` (spec §6.1). `rest` is the unfinished tail to
 * carry into the next chunk; events are separated by a blank line.
 */
export function parseSseChunk(buffer: string): { lines: DbtLogLineDto[]; rest: string } {
  const normalised = buffer.replace(/\r\n/g, "\n");
  const events = normalised.split("\n\n");
  const rest = events.pop() ?? "";
  const lines: DbtLogLineDto[] = [];
  for (const ev of events) {
    const data = ev
      .split("\n")
      .filter((l) => l.startsWith("data:"))
      .map((l) => l.slice(5).replace(/^ /, ""))
      .join("\n");
    if (data === "") continue;
    try {
      const parsed = JSON.parse(data) as Partial<DbtLogLineDto>;
      if (typeof parsed.seq === "number" && typeof parsed.message === "string") {
        lines.push({ seq: parsed.seq, ts: parsed.ts ?? "", level: parsed.level ?? "info", message: parsed.message });
      }
    } catch {
      /* a comment or keep-alive frame is not a log line */
    }
  }
  return { lines, rest };
}

/** Merge a batch in by `seq`: a reconnect resumes `after=<seq>`, but a repeat must not double a line. */
export function mergeLogLines(have: readonly DbtLogLineDto[], incoming: readonly DbtLogLineDto[]): DbtLogLineDto[] {
  if (incoming.length === 0) return have as DbtLogLineDto[];
  const seen = new Set(have.map((l) => l.seq));
  const fresh = incoming.filter((l) => !seen.has(l.seq));
  if (fresh.length === 0) return have as DbtLogLineDto[];
  return [...have, ...fresh].sort((a, b) => a.seq - b.seq);
}
