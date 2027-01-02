import { sentence } from "./jobForm";

/** The one sentence under a field; it is read out when it appears. */
export function FieldIssue({ id, message }: { id: string; message: string | undefined }) {
  if (!message) return null;
  return (
    <p id={id} role="alert" className="break-words text-sm text-destructive">
      {sentence(message)}
    </p>
  );
}
