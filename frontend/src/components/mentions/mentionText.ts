// Mentions in Sheets comments (S5 §7.4) and planning texts. The box shows "@Name"; the server stores `@[<user id>]` and
// fills the name in when it shows the text. Pure: no React, no I/O. A name is only ever text.

/** One mention in the text being typed: `text.slice(start, end)` is "@" + name. */
export interface MentionSpan {
  start: number;
  end: number;
  id: string;
  name: string;
}

export interface MentionDraft {
  text: string;
  spans: MentionSpan[];
}

export interface MentionPerson {
  id: string;
  name: string;
}

/** The name of a mentioned account that is gone (spec §7.3). */
export const FORMER_USER = "Former user";

/** A stored mention: `@[` + a UUID + `]`. Anything else that looks like it stays text. */
const STORED = /@\[([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\]/g;

/** A query longer than this is not a name being looked for. */
const MAX_QUERY = 40;

const inside = (spans: readonly MentionSpan[], at: number) => spans.some(s => at > s.start && at < s.end);

/**
 * The `@query` the caret is in, or null. `@` counts at the start, after white space or an opening bracket, so a mail
 * address (`a@b.com`) opens nothing; the query has no white space and is at most 40 characters.
 */
export function mentionQuery(text: string, caret: number, spans: readonly MentionSpan[]): { start: number; query: string } | null {
  for (let i = caret - 1; i >= 0 && caret - i <= MAX_QUERY + 1; i--) {
    const ch = text[i]!;
    if (/\s/.test(ch)) return null;
    if (ch !== "@") continue;
    const before = i === 0 ? "" : text[i - 1]!;
    if (before !== "" && !/[\s([{]/.test(before)) return null;
    if (inside(spans, i + 1) || spans.some(s => s.start === i)) return null;
    return { start: i, query: text.slice(i + 1, caret) };
  }
  return null;
}

/** Puts "@Name " in place of `range` (the typed `@query`) and records the mention. */
export function insertMention(draft: MentionDraft, range: { start: number; end: number }, person: MentionPerson): MentionDraft {
  const label = `@${person.name}`;
  const text = `${draft.text.slice(0, range.start)}${label} ${draft.text.slice(range.end)}`;
  const delta = label.length + 1 - (range.end - range.start);
  const spans = draft.spans
    .filter(s => s.end <= range.start || s.start >= range.end)
    .map(s => (s.start >= range.end ? { ...s, start: s.start + delta, end: s.end + delta } : s));
  spans.push({ start: range.start, end: range.start + label.length, id: person.id, name: person.name });
  spans.sort((a, b) => a.start - b.start);
  return { text, spans };
}

/**
 * The draft after the box's text became `next` (`caret` is where the caret is after the change, to place an edit in a
 * run of equal characters). Mentions before or after the change move with it; a mention the change touches is removed
 * whole, with whatever of its name was left, so a mention is never half a name.
 */
export function applyText(prev: MentionDraft, next: string, caret: number = next.length): MentionDraft {
  const old = prev.text;
  if (next === old) return prev;
  let p = 0;
  const maxP = Math.min(old.length, next.length);
  while (p < maxP && old[p] === next[p]) p++;
  // The change ends at the caret at the latest, so typing inside "aaa" is placed where it was typed.
  p = Math.min(p, caret);
  let s = 0;
  const maxS = Math.min(old.length - p, next.length - Math.max(p, caret));
  while (s < maxS && old[old.length - 1 - s] === next[next.length - 1 - s]) s++;
  const oldEnd = old.length - s;
  const newEnd = next.length - s;
  const delta = newEnd - oldEnd;

  const keep: MentionSpan[] = [];
  // Pieces of touched mentions still in `next`, as [from, to) of `next`, removed below.
  const cut: [number, number][] = [];
  for (const span of prev.spans) {
    if (span.end <= p) {
      keep.push(span);
      continue;
    }
    if (span.start >= oldEnd) {
      keep.push({ ...span, start: span.start + delta, end: span.end + delta });
      continue;
    }
    if (span.start < p) cut.push([span.start, p]);
    if (span.end > oldEnd) cut.push([newEnd, newEnd + span.end - oldEnd]);
  }
  if (cut.length === 0) return { text: next, spans: keep };

  cut.sort((a, b) => a[0] - b[0]);
  let text = "";
  let at = 0;
  for (const [from, to] of cut) {
    text += next.slice(at, from);
    at = to;
  }
  text += next.slice(at);
  const removedBefore = (pos: number) => cut.reduce((n, [from, to]) => n + (to <= pos ? to - from : 0), 0);
  const spans = keep.map(k => {
    const shift = removedBefore(k.start);
    return shift === 0 ? k : { ...k, start: k.start - shift, end: k.end - shift };
  });
  return { text, spans };
}

/** The text to send: each mention as `@[id]`, and the ids, each once, in order of first use. */
export function encodeMentions(draft: MentionDraft): { body: string; mentions: string[] } {
  let body = "";
  let at = 0;
  const mentions: string[] = [];
  for (const s of [...draft.spans].sort((a, b) => a.start - b.start)) {
    body += `${draft.text.slice(at, s.start)}@[${s.id}]`;
    at = s.end;
    if (!mentions.includes(s.id)) mentions.push(s.id);
  }
  body += draft.text.slice(at);
  return { body, mentions };
}

/** The name the server sent for `id`; "Former user" when it sent none (or sent something that is not a list of people). */
function nameOf(id: string, people: readonly MentionPerson[] | null | undefined): string {
  if (!Array.isArray(people)) return FORMER_USER;
  const name = people.find(p => typeof p === "object" && p !== null && p.id === id)?.name;
  return typeof name === "string" && name !== "" ? name : FORMER_USER;
}

/**
 * A stored body as a draft to edit: `@[id]` back to "@Name"; an id the server did not name is "Former user", or with
 * `knownOnly` stays as written (planning: a mark in code or a quote is not a mention, and the server does not name it).
 */
export function decodeMentions(body: string, people: readonly MentionPerson[] | null | undefined, knownOnly = false): MentionDraft {
  let text = "";
  let at = 0;
  const spans: MentionSpan[] = [];
  for (const m of body.matchAll(STORED)) {
    const id = m[1]!;
    if (knownOnly && !people?.some(p => p.id === id)) continue;
    text += body.slice(at, m.index);
    const name = nameOf(id, people);
    spans.push({ start: text.length, end: text.length + name.length + 1, id, name });
    text += `@${name}`;
    at = m.index + m[0].length;
  }
  text += body.slice(at);
  return { text, spans };
}

/** A stored body split into plain text and mentions ("@Name"), for display as text. */
export function mentionParts(body: string, people: readonly MentionPerson[] | null | undefined): { text: string; mention?: true }[] {
  const out: { text: string; mention?: true }[] = [];
  let at = 0;
  for (const m of body.matchAll(STORED)) {
    if (m.index > at) out.push({ text: body.slice(at, m.index) });
    const name = nameOf(m[1]!, people);
    // Someone who left is only text: the chip stands for a current member.
    out.push(name === FORMER_USER ? { text: `@${name}` } : { text: `@${name}`, mention: true });
    at = m.index + m[0].length;
  }
  if (at < body.length) out.push({ text: body.slice(at) });
  return out;
}
