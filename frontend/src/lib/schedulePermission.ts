import type { ScheduleType } from "@/api/alerts";
import { ApiError } from "@/api/client";
import { errorStatus } from "@/lib/httpStatus";
import { errorText } from "@/lib/errorText";

/** What a schedule is called in a permission sentence, per its type. */
export function scheduleNoun(type: ScheduleType): string {
  if (type === "report") return "report";
  if (type === "dataapi_alert") return "Data API alert";
  if (type === "dbt_alert") return "dbt alert";
  return "alert";
}

/** The sentence a 403 on an alert/report write shows, naming the change refused. */
export function scheduleForbiddenMessage(type: ScheduleType): string {
  return `You don't have permission to change this ${scheduleNoun(type)}.`;
}

/** Error text for a schedule mutation: a 403 gets the permission sentence, except a folder
 *  refusal, where the server's sentence names what is missing. */
export function scheduleErrorText(type: ScheduleType, err: unknown, fallback?: string): string {
  const folder = err instanceof ApiError && err.code === "folder_write_required";
  if (errorStatus(err) === 403 && !folder) return scheduleForbiddenMessage(type);
  return errorText(err, fallback);
}
