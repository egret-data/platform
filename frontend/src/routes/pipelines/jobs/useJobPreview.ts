import { useEffect, useRef, useState } from "react";
import { dbtRenderScheduledJob, type DbtJobPreview, type DbtJobValues } from "./jobTypes";

const DELAY_MS = 300;

export interface JobPreview {
  /** The newest answer, which may be for values typed a moment ago. */
  preview: DbtJobPreview | undefined;
  /** True when `preview` answers what the form holds now. */
  current: boolean;
  /** The last file the server wrote, kept while the form has issues. */
  lastText: string | null;
  error: unknown;
}

/** The server's file, issues and next starts for what the form holds, asked after the last key. */
export function useJobPreview(ws: string, projectId: string, values: DbtJobValues): JobPreview {
  const key = JSON.stringify([projectId, values]);
  const [answer, setAnswer] = useState<{ key: string; preview?: DbtJobPreview; error?: unknown }>({ key: "" });
  const [lastText, setLastText] = useState<string | null>(null);
  /** The number of the newest question; an answer to an older one is dropped. */
  const asked = useRef(0);

  useEffect(() => {
    const timer = setTimeout(() => {
      const mine = ++asked.current;
      const [project, sent] = JSON.parse(key) as [string, DbtJobValues];
      dbtRenderScheduledJob(ws, project, sent).then(
        (r) => {
          if (mine !== asked.current) return;
          setAnswer({ key, preview: r.data });
          if (r.data.text) setLastText(r.data.text);
        },
        (error: unknown) => {
          if (mine === asked.current) setAnswer((a) => ({ key, preview: a.preview, error }));
        },
      );
    }, DELAY_MS);
    return () => clearTimeout(timer);
  }, [ws, key]);

  return { preview: answer.preview, current: answer.key === key && !answer.error, lastText, error: answer.key === key ? answer.error : undefined };
}
