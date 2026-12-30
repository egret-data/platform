/** The search text of the issues list (`q`, spec 9.3): splitting and joining terms only. */

const WHITESPACE = /\s/u;

/** The terms of `q`, with quoted values kept together; an unclosed quote runs to the end. */
export function terms(q: string): string[] {
  const out: string[] = [];
  let cur = "";
  let quoted = false;
  const push = () => {
    if (cur) {
      out.push(cur);
      cur = "";
    }
  };
  for (const ch of q) {
    if (quoted) {
      cur += ch;
      if (ch === '"') quoted = false;
    } else if (ch === '"') {
      quoted = true;
      cur += ch;
    } else if (WHITESPACE.test(ch)) {
      push();
    } else {
      cur += ch;
    }
  }
  push();
  return out;
}

interface Part {
  key: string;
  value: string;
}

/** A qualifier token (`key:value`); a colon in a quoted word is not a qualifier. */
function splitToken(token: string): Part | null {
  const colon = token.indexOf(":");
  if (colon <= 0 || colon === token.length - 1) return null;
  const key = token.slice(0, colon);
  if (key.includes('"')) return null;
  let value = token.slice(colon + 1);
  if (value.startsWith('"')) {
    value = value.endsWith('"') && value.length >= 2 ? value.slice(1, -1) : value.slice(1);
  }
  return { key, value };
}

function matches(token: string, key: string, value: string): boolean {
  const part = splitToken(token);
  return part !== null && part.key.toLowerCase() === key.toLowerCase() && part.value === value;
}

export function hasTerm(q: string, key: string, value: string): boolean {
  return terms(q).some((token) => matches(token, key, value));
}

function quoteValue(value: string): string {
  return WHITESPACE.test(value) ? `"${value}"` : value;
}

export function toggleTerm(q: string, key: string, value: string, many = false): string {
  const current = terms(q);
  if (current.some((token) => matches(token, key, value))) {
    return current.filter((token) => !matches(token, key, value)).join(" ");
  }
  const kept = many
    ? current
    : current.filter((token) => {
        const part = splitToken(token);
        return part === null || part.key.toLowerCase() !== key.toLowerCase();
      });
  return [...kept, `${key}:${quoteValue(value)}`].join(" ");
}
