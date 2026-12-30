import { useEffect, useState } from "react";
import { useSearchParams } from "react-router-dom";

/**
 * The search box and the URL's `q` hold one answer (FE-PAGE-2). The first visit
 * opens on `is:open`; typing is a draft until Enter, and every menu or toggle
 * pushes a history entry so Back restores the previous search.
 */
export function useSearch(defaultQuery = "is:open") {
  const [params, setParams] = useSearchParams();
  const has = params.has("q");
  const q = has ? (params.get("q") ?? "") : defaultQuery;
  const [draft, setDraft] = useState({ q, text: q });
  useEffect(() => {
    setDraft((prev) => (prev.q === q ? prev : { q, text: q }));
  }, [q]);
  const text = draft.text;
  const setText = (value: string) => setDraft({ q, text: value });

  useEffect(() => {
    if (has) return;
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        next.set("q", defaultQuery);
        return next;
      },
      { replace: true },
    );
  }, [has, defaultQuery, setParams]);

  const commit = (nextQ: string) => {
    setDraft({ q, text: nextQ });
    if (nextQ === q) return;
    setParams((prev) => {
      const next = new URLSearchParams(prev);
      next.set("q", nextQ);
      return next;
    });
  };

  return { q, text, setText, commit };
}
