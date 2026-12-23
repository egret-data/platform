import { useState } from "react";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";

import { FormulaEditor } from "../formula/FormulaEditor";
import type { FormulaCheckFn, FunctionDoc } from "../formula/types";
import { FORMULA_HELP_UNAVAILABLE } from "./formulaTools";

export interface AddCalcColumnProps {
  /** The tab's key, for the live check. */
  tab: string;
  functions: readonly FunctionDoc[];
  check?: FormulaCheckFn;
  /** Title of the column the new one goes after; `null` when it goes last. */
  afterTitle: string | null;
  /** Why this name cannot be used, or `null`. */
  nameError: (name: string) => string | null;
  onSubmit: (input: { name: string; formula: string }) => void;
  onClose: () => void;
  unavailable?: boolean;
}

/** The dialog behind “Add calculated column”: a name and a formula, with the editor's autocomplete and live check. */
export function AddCalcColumn({ tab, functions, check, afterTitle, nameError, onSubmit, onClose, unavailable = false }: AddCalcColumnProps) {
  const [name, setName] = useState("");
  const [formula, setFormula] = useState("=");
  const [problem, setProblem] = useState<string | null>(null);

  const submit = (text: string) => {
    const reason = nameError(name);
    if (reason !== null) {
      setProblem(reason);
      return;
    }
    const value = text.trim();
    if (!value.startsWith("=") || value === "=") {
      setProblem("Enter a formula after the = sign, for example =[@Revenue]-[@Cost].");
      return;
    }
    onSubmit({ name: name.trim(), formula: value });
    onClose();
  };

  return (
    <Dialog open onOpenChange={open => !open && onClose()}>
      <DialogContent className="sm:max-w-lg" onCloseAutoFocus={event => event.preventDefault()}>
        <DialogHeader>
          <DialogTitle>Add calculated column</DialogTitle>
          <DialogDescription>{afterTitle === null ? "The column is added at the end." : `The column is added after ${afterTitle}.`}</DialogDescription>
        </DialogHeader>
        <form
          className="space-y-3"
          onSubmit={event => {
            event.preventDefault();
            submit(formula);
          }}
        >
          <label className="flex flex-col gap-1 text-xs text-muted-foreground">
            Name
            <Input aria-label="Column name" autoFocus value={name} onChange={event => setName(event.target.value)} placeholder="Net" />
          </label>
          <div className="flex flex-col gap-1 text-xs text-muted-foreground">
            Formula
            <FormulaEditor
              initialValue="="
              startMode="edit"
              tab={tab}
              at={null}
              grid={{ rows: 1, cols: 1, row: 0, col: 0 }}
              functions={functions}
              check={check}
              autoFocus={false}
              popup="inline"
              onChange={setFormula}
              onCommit={(value, move) => {
                // Enter adds the column; Tab has nowhere to go in a dialog and is ignored.
                if (move.dCol === 0) submit(value);
              }}
              onCancel={onClose}
            />
          </div>
          {unavailable && <p className="text-xs text-muted-foreground">{FORMULA_HELP_UNAVAILABLE}</p>}
          {problem !== null && (
            <p role="alert" className="text-xs text-destructive">
              {problem}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit">Add column</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
