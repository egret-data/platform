import { apiFetch } from "@/api/client";
import type { EditGrant, EditRequest, EditState } from "@/api/generated/model";
import {
  getSheetsReleaseEditUrl,
  sheetsAnswerEditRequest,
  sheetsCreateEditRequest,
  sheetsDeleteEditRequest,
  sheetsGetEdit,
  sheetsMoveEditHere,
  sheetsReleaseEdit,
  sheetsRenewEdit,
  sheetsStartEdit,
  sheetsTakeOverEdit,
} from "@/api/generated/sheets/sheets";

/** The edit routes of one workbook for one browser tab (spec §9.1), unwrapped from the generated client's envelope. */
export interface LeaseClient {
  get: () => Promise<EditState>;
  start: () => Promise<EditGrant>;
  renew: (leaseId: string) => Promise<EditState>;
  release: (leaseId: string) => Promise<void>;
  /** `pagehide`: the same release as a `keepalive` request that outlives the page. */
  releaseOnLeave: (leaseId: string) => void;
  takeOver: () => Promise<EditState>;
  moveHere: () => Promise<EditState>;
  ask: () => Promise<EditRequest>;
  cancelAsk: (request: string) => Promise<void>;
  answer: (request: string, leaseId: string, give: boolean) => Promise<EditState>;
}

export function createLeaseClient(ws: string, id: string, client: string): LeaseClient {
  return {
    get: async () => (await sheetsGetEdit(ws, id, { client })).data as EditState,
    start: async () => (await sheetsStartEdit(ws, id, { client })).data as EditGrant,
    renew: async leaseId => (await sheetsRenewEdit(ws, id, { client, lease_id: leaseId })).data as EditState,
    release: async leaseId => {
      await sheetsReleaseEdit(ws, id, { client, lease_id: leaseId });
    },
    releaseOnLeave: leaseId => {
      // `sendBeacon` cannot carry the CSRF header; `apiFetch` adds it and issues the request synchronously.
      void apiFetch(getSheetsReleaseEditUrl(ws, id).replace(/^\/api/, ""), {
        method: "POST",
        keepalive: true,
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ client, lease_id: leaseId }),
      }).catch(() => undefined);
    },
    takeOver: async () => (await sheetsTakeOverEdit(ws, id, { client })).data as EditState,
    moveHere: async () => (await sheetsMoveEditHere(ws, id, { client })).data as EditState,
    ask: async () => (await sheetsCreateEditRequest(ws, id, { client })).data as EditRequest,
    cancelAsk: async request => {
      await sheetsDeleteEditRequest(ws, id, request);
    },
    answer: async (request, leaseId, give) => (await sheetsAnswerEditRequest(ws, id, request, { client, lease_id: leaseId, give })).data as EditState,
  };
}
