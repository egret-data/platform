import { AlignCenter, AlignLeft, AlignRight, Bold, Italic, Underline } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { MAX_FORMAT_CODE, SHORTCUT_FORMATS } from "../grid/sheet/formats";
import type { CellStyle, CellStylePatch } from "../grid/sheet/types";

const NUMBER_FORMATS: { label: string; code: string | null; hint: string }[] = [
  { label: "Automatic", code: null, hint: "" },
  { label: "Number", code: SHORTCUT_FORMATS[0], hint: "1,000.12" },
  { label: "Percent", code: SHORTCUT_FORMATS[4], hint: "10%" },
  { label: "Currency", code: SHORTCUT_FORMATS[3], hint: "$1,000.12" },
  { label: "Date", code: SHORTCUT_FORMATS[2], hint: "9-Sep-26" },
  { label: "Time", code: SHORTCUT_FORMATS[1], hint: "3:59 PM" },
  { label: "Scientific", code: SHORTCUT_FORMATS[5], hint: "1.01E+03" },
];

interface FormatMenuProps {
  /** The active cell's style. */
  style: CellStyle;
  canWrite: boolean;
  onFormat: (patch: CellStylePatch) => void;
  /** Clear formats / Clear all of the selection; the items are left out when not given. */
  onClear?: (what: "formats" | "all") => void;
}

/** The toolbar's Format menu: number formats, a custom code, bold/italic/underline and alignment. */
export function FormatMenu({ style, canWrite, onFormat, onClear }: FormatMenuProps) {
  const [custom, setCustom] = useState(false);
  const [code, setCode] = useState("");
  const tooLong = code.length > MAX_FORMAT_CODE;
  return (
    <>
      <DropdownMenu modal={false}>
        <DropdownMenuTrigger asChild>
          <Button type="button" variant="ghost" size="sm" disabled={!canWrite} aria-label="Format">
            Format
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" aria-label="Format" aria-labelledby={undefined} className="w-64" data-name="format-menu">
          {NUMBER_FORMATS.map(f => (
            <DropdownMenuItem key={f.label} onSelect={() => onFormat({ num_fmt: f.code })}>
              <span className="flex-1">{f.label}</span>
              {f.hint !== "" && <span className="ml-4 text-xs text-muted-foreground">{f.hint}</span>}
            </DropdownMenuItem>
          ))}
          <DropdownMenuItem
            onSelect={() => {
              setCode(style.num_fmt ?? "");
              setCustom(true);
            }}
          >
            Custom format…
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuCheckboxItem checked={style.b} onCheckedChange={v => onFormat({ b: v === true ? true : null })}>
            <Bold aria-hidden className="mr-2 h-4 w-4" /> Bold
          </DropdownMenuCheckboxItem>
          <DropdownMenuCheckboxItem checked={style.i} onCheckedChange={v => onFormat({ i: v === true ? true : null })}>
            <Italic aria-hidden className="mr-2 h-4 w-4" /> Italic
          </DropdownMenuCheckboxItem>
          <DropdownMenuCheckboxItem checked={style.u} onCheckedChange={v => onFormat({ u: v === true ? true : null })}>
            <Underline aria-hidden className="mr-2 h-4 w-4" /> Underline
          </DropdownMenuCheckboxItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => onFormat({ h: "left" })}>
            <AlignLeft aria-hidden className="mr-2 h-4 w-4" /> Align left
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => onFormat({ h: "center" })}>
            <AlignCenter aria-hidden className="mr-2 h-4 w-4" /> Align center
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => onFormat({ h: "right" })}>
            <AlignRight aria-hidden className="mr-2 h-4 w-4" /> Align right
          </DropdownMenuItem>
          {onClear !== undefined && (
            <>
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={() => onClear("formats")}>Clear formats</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => onClear("all")}>Clear all</DropdownMenuItem>
            </>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      <Dialog open={custom} onOpenChange={setCustom}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Custom number format</DialogTitle>
          </DialogHeader>
          <Input aria-label="Custom number format" value={code} onChange={e => setCode(e.target.value)} placeholder="#,##0.00;[Red]-#,##0.00" aria-invalid={tooLong} />
          {tooLong && <p role="alert" className="text-xs text-destructive">A format code can have at most {MAX_FORMAT_CODE} characters.</p>}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={() => setCustom(false)}>
              Cancel
            </Button>
            <Button
              type="button"
              disabled={tooLong}
              onClick={() => {
                onFormat({ num_fmt: code.trim() === "" ? null : code.trim() });
                setCustom(false);
              }}
            >
              Apply
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
