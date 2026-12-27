import { Ban } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { ColorPicker } from "../shell/format/ColorPicker";

const capital = (s: string) => `${s[0]!.toUpperCase()}${s.slice(1)}`;

/** A button that shows a colour, says it in its name, and opens the picker for another. */
export function ColorButton({ label, text, value, onPick }: { label: string; text?: string; value: string | null; onPick: (color: string | null) => void }) {
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button type="button" size="sm" variant="outline" className="h-7 gap-1 px-2" aria-label={`${capital(label)}: ${value ?? "none"}`}>
          {text}
          {value === null ? (
            <Ban aria-hidden className="h-4 w-4 text-muted-foreground" />
          ) : (
            <span aria-hidden className="inline-block h-4 w-4 rounded-sm border" style={{ backgroundColor: value }} />
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-auto p-3">
        <ColorPicker
          label={label}
          value={value}
          onPick={color => {
            onPick(color);
            setOpen(false);
          }}
        />
      </PopoverContent>
    </Popover>
  );
}
