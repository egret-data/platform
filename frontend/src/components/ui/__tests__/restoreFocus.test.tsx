import { useState } from "react";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { FolderNameDialog } from "@/components/explore/FolderNameDialog";
import { Dialog, DialogContent, DialogTitle, DialogDescription } from "@/components/ui/dialog";
import { AlertDialog, AlertDialogContent, AlertDialogTitle, AlertDialogDescription, AlertDialogCancel } from "@/components/ui/alert-dialog";
import { Sheet, SheetContent, SheetTitle, SheetDescription } from "@/components/ui/sheet";

vi.mock("@/api/sqllab", () => ({
  useDatabases: () => ({ data: [{ id: "db1", name: "wh", engine: "trino" }] }),
  useCatalogs: () => ({ data: [] }),
  useSchemas: () => ({ data: [] }),
  useTables: () => ({ data: [] }),
}));
vi.mock("@/api/datasets", () => ({
  useCreateDataset: () => ({ mutateAsync: vi.fn(), isPending: false }),
}));
import { CreateDatasetDialog } from "@/components/dataset/CreateDatasetDialog";

/**
 * A dialog opened by a plain button (controlled `open`, no `DialogTrigger`) has to hand focus
 * back to that button on Esc and on Close. Keyboard and screen-reader users otherwise land on
 * <body> and have to tab in from the top of the page.
 */
function Opener({ children, unmountOpener = false }: {
  children: (p: { open: boolean; setOpen: (o: boolean) => void }) => React.ReactNode;
  unmountOpener?: boolean;
}) {
  const [open, setOpen] = useState(false);
  return (
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        {!(unmountOpener && open) && <button type="button" onClick={() => setOpen(true)}>Open it</button>}
        {children({ open, setOpen })}
      </MemoryRouter>
    </QueryClientProvider>
  );
}

const folder = ({ open, setOpen }: { open: boolean; setOpen: (o: boolean) => void }) => (
  <FolderNameDialog open={open} title="New folder" onOpenChange={setOpen} onSubmit={vi.fn()} />
);
const dataset = ({ open, setOpen }: { open: boolean; setOpen: (o: boolean) => void }) => (
  <CreateDatasetDialog ws="eng" open={open} onOpenChange={setOpen} />
);

describe.each([
  ["FolderNameDialog (New folder)", folder],
  ["CreateDatasetDialog", dataset],
])("%s returns focus to the button that opened it", (_name, content) => {
  it("on Esc", async () => {
    const user = userEvent.setup();
    render(<Opener>{content}</Opener>);
    const opener = screen.getByRole("button", { name: "Open it" });
    await user.click(opener);
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(opener).toHaveFocus();
  });

  it("on the Close button", async () => {
    const user = userEvent.setup();
    render(<Opener>{content}</Opener>);
    const opener = screen.getByRole("button", { name: "Open it" });
    await user.click(opener);
    await user.click(await screen.findByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(opener).toHaveFocus();
  });
});

describe("useRestoreFocus", () => {
  it("leaves the default alone when the opener is gone", async () => {
    const user = userEvent.setup();
    render(<Opener unmountOpener>{folder}</Opener>);
    await user.click(screen.getByRole("button", { name: "Open it" }));
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(document.activeElement === document.body || document.activeElement === null).toBe(true);
  });

  it("lets a caller's onCloseAutoFocus choose another place", async () => {
    const user = userEvent.setup();
    render(
      <Opener>
        {({ open, setOpen }) => (
          <>
            <input aria-label="Elsewhere" />
            <Dialog open={open} onOpenChange={setOpen}>
              <DialogContent onCloseAutoFocus={(e) => { e.preventDefault(); screen.getByLabelText("Elsewhere").focus(); }}>
                <DialogTitle>T</DialogTitle><DialogDescription>d</DialogDescription>
              </DialogContent>
            </Dialog>
          </>
        )}
      </Opener>,
    );
    await user.click(screen.getByRole("button", { name: "Open it" }));
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.getByLabelText("Elsewhere")).toHaveFocus());
  });

  it("alert dialog: Cancel returns focus to the opener", async () => {
    const user = userEvent.setup();
    render(
      <Opener>
        {({ open, setOpen }) => (
          <AlertDialog open={open} onOpenChange={setOpen}>
            <AlertDialogContent>
              <AlertDialogTitle>Sure?</AlertDialogTitle><AlertDialogDescription>d</AlertDialogDescription>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
            </AlertDialogContent>
          </AlertDialog>
        )}
      </Opener>,
    );
    const opener = screen.getByRole("button", { name: "Open it" });
    await user.click(opener);
    await user.click(await screen.findByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(opener).toHaveFocus();
  });

  it("sheet: Esc returns focus to the opener", async () => {
    const user = userEvent.setup();
    render(
      <Opener>
        {({ open, setOpen }) => (
          <Sheet open={open} onOpenChange={setOpen}>
            <SheetContent><SheetTitle>S</SheetTitle><SheetDescription>d</SheetDescription></SheetContent>
          </Sheet>
        )}
      </Opener>,
    );
    const opener = screen.getByRole("button", { name: "Open it" });
    await user.click(opener);
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(opener).toHaveFocus();
  });
});
