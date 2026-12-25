import { useState } from "react";
import { Button } from "@/components/ui/button";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import type { EditLease } from "./useEditLease";

type BarLease = Pick<EditLease, "status" | "who" | "handingTo" | "syncing" | "asked" | "notice" | "state" | "done" | "takeOver" | "ask" | "cancelAsk" | "moveHere" | "dismissNotice">;

/**
 * The bar under the title (spec §10): who is editing and what this person can do about it. Free, and a server without
 * the lease routes, show nothing. A reader sees who is editing and no button.
 */
export function EditControlBar({ lease, canWrite }: { lease: BarLease; canWrite?: boolean }) {
  const [confirming, setConfirming] = useState(false);
  const { status, who, state } = lease;
  const can = state?.can;
  // `can.edit` from the server means "may type right now" (false while someone else holds control), so it cannot say who may
  // ask or move here. The workbook's own write permission does; without it (an old caller) fall back to the state.
  const mayWrite = canWrite ?? can?.edit === true;
  const text =
    status === "holder"
      ? lease.syncing
        ? "Getting the latest changes…"
        : "You are editing"
      : status === "handover"
        ? `Handing control to ${lease.handingTo ?? "someone"}… saving your changes`
        : status === "other"
          ? `${who ?? "Someone"} is editing`
          : status === "other_tab"
            ? "You are editing in another tab"
            : null;
  if (text === null && lease.notice === null) return null;

  return (
    <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-sm" data-name="edit-bar">
      {text !== null && <span className="font-medium">{text}</span>}
      {status === "holder" && !lease.syncing && (
        <Button type="button" size="sm" variant="outline" onClick={() => void lease.done()}>
          Done editing
        </Button>
      )}
      {status === "other_tab" && mayWrite && (
        <Button type="button" size="sm" variant="outline" onClick={() => void lease.moveHere()}>
          Edit here
        </Button>
      )}
      {status === "other" && can?.take_over === true && (
        <Button type="button" size="sm" variant="outline" onClick={() => setConfirming(true)}>
          Take over
        </Button>
      )}
      {status === "other" && can?.take_over !== true && mayWrite && !lease.asked && (
        <Button type="button" size="sm" variant="outline" onClick={() => void lease.ask()}>
          Ask to edit
        </Button>
      )}
      {status === "other" && lease.asked && (
        <>
          <span className="text-muted-foreground">Waiting for {who ?? "them"} to answer</span>
          <Button type="button" size="sm" variant="ghost" onClick={() => void lease.cancelAsk()}>
            Cancel
          </Button>
        </>
      )}
      {lease.notice !== null && (
        <span role="alert" className="text-destructive">
          {lease.notice}{" "}
          <Button type="button" size="sm" variant="ghost" onClick={lease.dismissNotice}>
            Dismiss
          </Button>
        </span>
      )}
      <AlertDialog open={confirming} onOpenChange={setConfirming}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Take over from {who ?? "the editor"}?</AlertDialogTitle>
            <AlertDialogDescription>{who ?? "They"} is editing this workbook. They get a few seconds to save, then you take control.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction onClick={() => void lease.takeOver()}>Take over</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
