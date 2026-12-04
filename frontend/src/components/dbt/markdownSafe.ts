/**
 * What a link in a previewed `.md` file may be. The preview renders with react-markdown, which
 * never turns raw HTML into elements (a `<script>` shows as text), so the remaining risk is the
 * URLs: `javascript:`, `data:` and the like. Anything that is not http(s), mailto or an in-page
 * anchor is not a link at all.
 */
export type HrefKind = { kind: "external" | "anchor"; href: string } | { kind: "blocked" };

export function classifyHref(raw: string | undefined | null): HrefKind {
  const href = (raw ?? "").trim();
  if (href === "") return { kind: "blocked" };
  if (href.startsWith("#")) return { kind: "anchor", href };
  // `//host/x` is protocol-relative: a different origin, not a repository path.
  if (href.startsWith("//")) return { kind: "blocked" };
  let url: URL;
  try {
    // The WHATWG parser drops tabs and newlines inside a scheme (`java\tscript:`), like a browser.
    url = new URL(href, "http://relative.invalid/");
  } catch {
    return { kind: "blocked" };
  }
  const scheme = url.protocol.toLowerCase();
  if (url.hostname === "relative.invalid") return { kind: "blocked" }; // a repository-relative path: nothing to open
  if (scheme === "http:" || scheme === "https:" || scheme === "mailto:") return { kind: "external", href: url.href };
  return { kind: "blocked" };
}

/** react-markdown's `urlTransform`: drop every URL that is not safe to put in an `href`. */
export function safeUrlTransform(url: string): string | null {
  const c = classifyHref(url);
  return c.kind === "blocked" ? null : c.href;
}
