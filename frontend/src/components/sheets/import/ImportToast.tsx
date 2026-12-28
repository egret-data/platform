import { FileSpreadsheet, X } from "lucide-react";
import { Button } from "@/components/ui/button";

export interface ImportedFile {
  key: number;
  fileName: string;
  notices: readonly string[];
}

/** What an import changed beyond its preview: one card per file, on screen until it is dismissed (the dialog is closed by then). */
export function ImportToast({ items, onDismiss }: { items: readonly ImportedFile[]; onDismiss: (key: number) => void }) {
  if (items.length === 0) return null;
  return (
    <section aria-label="Imports" className="flex flex-col gap-2">
      {items.map(({ key, fileName, notices }) => (
        <div key={key} className="flex items-start gap-2 rounded-md border bg-background p-3 text-sm shadow-md">
          <FileSpreadsheet aria-hidden className="mt-0.5 h-4 w-4 shrink-0" />
          <div role="status" className="min-w-0 flex-1 space-y-1">
            <p className="break-words">Imported {fileName}. More changed than the preview said:</p>
            {notices.map((text, i) => (
              <p key={i} className="break-words text-xs text-warning">
                {text}
              </p>
            ))}
          </div>
          <Button type="button" size="icon" variant="ghost" className="h-6 w-6" aria-label={`Dismiss ${fileName}`} onClick={() => onDismiss(key)}>
            <X aria-hidden className="h-3.5 w-3.5" />
          </Button>
        </div>
      ))}
    </section>
  );
}
