import { useEffect, useState } from "react";
import { createRunQueue, type RunQueue } from "./runQueue";

/** The open workbook's queue for chart runs (G5 T5); null for the first moment. Closed with the screen, and a new one for another workbook. */
export function useRunQueue(workbookId: string): RunQueue | null {
  const [queue, setQueue] = useState<RunQueue | null>(null);
  useEffect(() => {
    const made = createRunQueue({ max: 3 });
    setQueue(made);
    return () => {
      setQueue(null);
      made.close();
    };
  }, [workbookId]);
  return queue;
}
