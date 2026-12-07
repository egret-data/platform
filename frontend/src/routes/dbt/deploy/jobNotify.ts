import type { DbtJobNotifications, DbtNotifyTarget } from "@/api/generated/model";

/** A deliberately loose address check: the server has the real one. */
const EMAIL = /^[^\s@,;]+@[^\s@,;]+\.[^\s@,;]+$/;
export const MAX_NOTIFY_EMAILS = 10;

/** The email addresses of one list, as the text the form shows (comma separated). */
export const emailsText = (targets: DbtNotifyTarget[] | undefined) =>
  (targets ?? [])
    .filter((t) => t.kind === "email")
    .map((t) => t.target)
    .join(", ");

export function parseEmails(text: string): string[] {
  return [...new Set(text.split(/[,;\s]+/).map((e) => e.trim()).filter(Boolean))];
}

export function emailsProblem(text: string): string | null {
  const list = parseEmails(text);
  if (list.length > MAX_NOTIFY_EMAILS) return `At most ${MAX_NOTIFY_EMAILS} addresses.`;
  const bad = list.find((e) => !EMAIL.test(e));
  return bad ? `"${bad}" is not an email address.` : null;
}

/**
 * The notifications to send: the addresses typed in the form, plus every target that is not an
 * email (a webhook set through the API) so editing the addresses here never drops it.
 */
export function buildNotifications(
  prior: DbtJobNotifications | undefined,
  onFailure: string,
  onSuccess: string,
): DbtJobNotifications {
  const keep = (l: DbtNotifyTarget[] | undefined) => (l ?? []).filter((t) => t.kind !== "email");
  const mail = (text: string): DbtNotifyTarget[] => parseEmails(text).map((target) => ({ kind: "email", target }));
  return {
    on_failure: [...mail(onFailure), ...keep(prior?.on_failure)],
    on_success: [...mail(onSuccess), ...keep(prior?.on_success)],
  };
}
