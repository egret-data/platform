import { useState } from "react";

/**
 * The head commit a reader is looking at: the first one the page saw. A push does not swap it;
 * `reload` moves to the newest one.
 */
export function useShownHead(page: string, latest: string | undefined) {
  const [held, setHeld] = useState<{ page: string; sha: string } | null>(null);
  const current = held?.page === page ? held.sha : undefined;
  if (current === undefined && latest !== undefined) setHeld({ page, sha: latest });
  return { sha: current ?? latest, reload: () => setHeld(null) };
}
