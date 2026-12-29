import { createElement, Fragment } from "react";
import { toast } from "sonner";

import type { OlderName, OlderVersions } from "@/api/generated/model";
import { OlderNamesNotice, olderNamesAsk, type OlderNameKind } from "@/components/access/OlderNamesNotice";
import { hasOlderVersions, OlderVersionsNotice } from "@/components/access/OlderVersionsNotice";

type Said = { older_versions?: OlderVersions; older_names?: OlderName[] };
/** A write's answer, as far as older versions go. */
type Answered = Said & { compile?: Said };

/**
 * After a write: what its answer says older versions lost, and what became of
 * it on the older names of the column. One message, raised outside the dialog
 * or page that wrote. It stays until closed when something was lost or is to be
 * checked; a restriction that simply followed is plain news. `response` is what
 * the generated client resolves; the API's description gives a create and a
 * delete no body, though the server sends one. `kind`: what was written.
 */
export function reportOlderVersions(response: unknown, kind?: OlderNameKind): void {
  const data = (response as { data?: Answered } | undefined)?.data;
  const older = data?.older_versions ?? data?.compile?.older_versions;
  const names = data?.older_names ?? data?.compile?.older_names ?? [];
  const lost = hasOlderVersions(older);
  if (!lost && names.length === 0) return;
  const stays = lost || olderNamesAsk(names);
  // Raised after the caller's success message, so that message does not cover this one.
  setTimeout(() => {
    (stays ? toast.warning : toast.info)("Older versions", {
      description: createElement(
        Fragment,
        null,
        createElement(OlderVersionsNotice, { older, after: true }),
        createElement(OlderNamesNotice, { names, kind }),
      ),
      closeButton: true,
      // Many outcomes on a narrow screen must not push the message off it.
      descriptionClassName: "max-h-[60vh] overflow-y-auto",
      ...(stays ? { duration: Infinity } : {}),
    });
  });
}
