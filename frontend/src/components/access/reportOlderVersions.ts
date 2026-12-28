import { createElement } from "react";
import { toast } from "sonner";

import type { OlderVersions } from "@/api/generated/model";
import { hasOlderVersions, OlderVersionsNotice } from "@/components/access/OlderVersionsNotice";

/** A write's answer, as far as older versions go. */
type Answered = { older_versions?: OlderVersions; compile?: { older_versions?: OlderVersions } };

/**
 * After a write: what its answer says older versions lost. It stays until
 * closed, and outlives the dialog or page that wrote. `response` is what the
 * generated client resolves; the API's description gives a create and a delete
 * no body, though the server sends one.
 */
export function reportOlderVersions(response: unknown): void {
  const data = (response as { data?: Answered } | undefined)?.data;
  const older = data?.older_versions ?? data?.compile?.older_versions;
  if (!hasOlderVersions(older)) return;
  // Raised after the caller's success message, so that message does not cover this one.
  setTimeout(() => {
    toast.warning("Older versions", {
      description: createElement(OlderVersionsNotice, { older, after: true }),
      duration: Infinity,
      closeButton: true,
    });
  });
}
