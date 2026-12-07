import { useMemo, useState } from "react";
import { toast } from "sonner";
import { ChevronDown, ChevronRight, Eye, EyeOff, File, FilePlus, Folder, FolderOpen, FolderPlus, MoreHorizontal } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { ancestors, baseName, BUILD_DIRS, isBuildPath, joinPath, parentDir, validateNewName, visibleRows, type TreeNode } from "../fileTree";
import { refFor } from "../modelRef";
import type { StudioFiles } from "./useStudioFiles";

const FLAG_CLASS: Record<string, string> = {
  M: "text-warning",
  A: "text-success",
  D: "text-destructive line-through",
  "?": "text-success",
  "•": "text-warning",
};

type NameDialog =
  | { kind: "file" | "folder"; dir: string }
  | { kind: "rename"; node: TreeNode };

function copy(text: string, label: string) {
  navigator.clipboard?.writeText(text).then(
    () => toast.success(label),
    () => toast.error("Copy failed"),
  );
}

export function FileExplorer({ files, onOpen }: { files: StudioFiles; onOpen: (path: string) => void }) {
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [menu, setMenu] = useState<{ node: TreeNode; x: number; y: number } | null>(null);
  const [nameDialog, setNameDialog] = useState<NameDialog | null>(null);
  const [deleting, setDeleting] = useState<TreeNode | null>(null);

  // Reveal the open file: expand its folders when it becomes the active tab.
  const [revealed, setRevealed] = useState<string | null>(null);
  if (files.active !== revealed) {
    setRevealed(files.active);
    if (files.active) {
      const active = files.active;
      setExpanded((prev) => {
        const next = new Set(prev);
        for (const a of ancestors(active)) next.add(a);
        return next.size === prev.size ? prev : next;
      });
    }
  }

  // Start with the top level open so a fresh project is not one closed folder.
  const seeded = files.tree.length > 0;
  const [didSeed, setDidSeed] = useState(false);
  if (seeded && !didSeed) {
    setDidSeed(true);
    setExpanded((prev) => (prev.size ? prev : new Set(files.tree.filter((n) => n.kind === "dir").map((n) => n.path))));
  }

  // dbt's `target/` and `logs/` are generated output: hidden until asked for, then dimmed.
  const [showBuild, setShowBuild] = useState(false);
  const hasBuild = files.tree.some((n) => n.kind === "dir" && BUILD_DIRS.has(n.path));
  const roots = useMemo(
    () => (showBuild ? files.tree : files.tree.filter((n) => !(n.kind === "dir" && BUILD_DIRS.has(n.path)))),
    [files.tree, showBuild],
  );
  const rows = useMemo(() => visibleRows(roots, expanded), [roots, expanded]);
  const toggle = (path: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (!next.delete(path)) next.add(path);
      return next;
    });

  const openMenuFor = (node: TreeNode, el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    setMenu({ node, x: r.left + 24, y: r.bottom });
  };

  return (
    <section aria-label="Files" className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center justify-between px-2 pt-2">
        <h2 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">Files</h2>
        <div className="flex gap-0.5">
          {hasBuild ? (
            <Button
              variant="ghost"
              size="sm"
              className="h-6 w-6 p-0"
              title={showBuild ? "Hide target/ and logs/" : "Show target/ and logs/"}
              aria-label={showBuild ? "Hide target and logs" : "Show target and logs"}
              aria-pressed={showBuild}
              onClick={() => setShowBuild((v) => !v)}
            >
              {showBuild ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
            </Button>
          ) : null}
          <Button variant="ghost" size="sm" className="h-6 w-6 p-0" title="New file" aria-label="New file" onClick={() => setNameDialog({ kind: "file", dir: "" })}>
            <FilePlus className="h-4 w-4" />
          </Button>
          <Button variant="ghost" size="sm" className="h-6 w-6 p-0" title="New folder" aria-label="New folder" onClick={() => setNameDialog({ kind: "folder", dir: "" })}>
            <FolderPlus className="h-4 w-4" />
          </Button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-auto py-1" data-testid="dbt-file-tree">
        {files.loading ? (
          <p className="px-2 py-2 text-xs text-muted-foreground">Loading files…</p>
        ) : files.listError ? (
          <p className="px-2 py-2 text-xs text-destructive">The file list could not be loaded.</p>
        ) : rows.length === 0 ? (
          <p className="px-2 py-2 text-xs text-muted-foreground">This project has no files yet.</p>
        ) : (
          <ul role="tree" aria-label="Project files">
            {rows.map(({ node, depth }) => {
              const isDir = node.kind === "dir";
              const open = expanded.has(node.path);
              const selected = files.active === node.path;
              return (
                <li
                  key={node.path}
                  role="treeitem"
                  aria-expanded={isDir ? open : undefined}
                  aria-selected={selected}
                  className={"group/row relative" + (isBuildPath(node.path) ? " opacity-50" : "")}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setMenu({ node, x: e.clientX, y: e.clientY });
                  }}
                >
                  <button
                    type="button"
                    onClick={() => (isDir ? toggle(node.path) : onOpen(node.path))}
                    onKeyDown={(e) => {
                      if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
                        e.preventDefault();
                        openMenuFor(node, e.currentTarget);
                      }
                    }}
                    style={{ paddingLeft: 8 + depth * 12 }}
                    title={node.path}
                    className={
                      "flex w-full items-center gap-1.5 py-1 pr-8 text-left text-sm hover:bg-accent " +
                      (selected ? "bg-accent font-medium" : "")
                    }
                  >
                    {isDir ? (
                      <>
                        {open ? <ChevronDown className="h-3.5 w-3.5 shrink-0" /> : <ChevronRight className="h-3.5 w-3.5 shrink-0" />}
                        {open ? <FolderOpen className="h-4 w-4 shrink-0 text-muted-foreground" /> : <Folder className="h-4 w-4 shrink-0 text-muted-foreground" />}
                      </>
                    ) : (
                      <>
                        <span className="w-3.5 shrink-0" />
                        <File className="h-4 w-4 shrink-0 text-muted-foreground" />
                      </>
                    )}
                    <span className={`min-w-0 flex-1 truncate ${node.flag === "D" ? "line-through" : ""}`}>{node.name}</span>
                    {node.flag ? (
                      <span className={`shrink-0 font-mono text-xs font-semibold ${FLAG_CLASS[node.flag] ?? ""}`} aria-label={`Git status ${node.flag}`}>
                        {node.flag}
                      </span>
                    ) : null}
                  </button>
                  <Button
                    variant="ghost"
                    size="sm"
                    aria-label={`Actions for ${node.name}`}
                    className="absolute right-0.5 top-0.5 h-6 w-6 p-0 opacity-0 focus-visible:opacity-100 group-hover/row:opacity-100"
                    onClick={(e) => openMenuFor(node, e.currentTarget)}
                  >
                    <MoreHorizontal className="h-4 w-4" />
                  </Button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      <DropdownMenu open={menu !== null} onOpenChange={(o) => !o && setMenu(null)}>
        <DropdownMenuTrigger asChild>
          <span aria-hidden className="pointer-events-none fixed h-0 w-0" style={{ left: menu?.x ?? 0, top: menu?.y ?? 0 }} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" onCloseAutoFocus={(e) => e.preventDefault()}>
          {menu ? (
            <>
              {menu.node.kind === "dir" ? (
                <>
                  <DropdownMenuItem onSelect={() => setNameDialog({ kind: "file", dir: menu.node.path })}>New file…</DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => setNameDialog({ kind: "folder", dir: menu.node.path })}>New folder…</DropdownMenuItem>
                  <DropdownMenuSeparator />
                </>
              ) : null}
              <DropdownMenuItem onSelect={() => setNameDialog({ kind: "rename", node: menu.node })}>Rename…</DropdownMenuItem>
              {menu.node.kind === "file" ? (
                <DropdownMenuItem
                  onSelect={async () => {
                    const p = await files.duplicate(menu.node.path);
                    if (p) onOpen(p);
                  }}
                >
                  Duplicate
                </DropdownMenuItem>
              ) : null}
              <DropdownMenuItem className="text-destructive focus:text-destructive" onSelect={() => setDeleting(menu.node)}>
                Delete…
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={() => copy(menu.node.path, "Path copied")}>Copy path</DropdownMenuItem>
              {refFor(menu.node.path) ? (
                <DropdownMenuItem onSelect={() => copy(refFor(menu.node.path)!, "Reference copied")}>Copy as ref</DropdownMenuItem>
              ) : null}
            </>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>

      <NameDialogView
        dialog={nameDialog}
        taken={files.paths}
        onClose={() => setNameDialog(null)}
        onSubmit={async (d, name) => {
          if (d.kind === "rename") {
            const to = joinPath(parentDir(d.node.path), name);
            return (await files.rename(d.node.path, to)) ? null : "The rename failed.";
          }
          if (d.kind === "folder") {
            const p = await files.createFolder(d.dir, name);
            if (p) setExpanded((prev) => new Set([...prev, ...ancestors(joinPath(d.dir, name)), joinPath(d.dir, name)]));
            return p ? null : "The folder could not be created.";
          }
          const p = await files.createFile(d.dir, name);
          if (p) {
            if (p.includes("/")) setExpanded((prev) => new Set([...prev, ...ancestors(p)]));
            onOpen(p);
          }
          return p ? null : "The file could not be created.";
        }}
      />

      <AlertDialog open={deleting !== null} onOpenChange={(o) => !o && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {deleting?.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              {deleting?.kind === "dir"
                ? "The folder and everything in it are deleted from your session."
                : "The file is deleted from your session."}{" "}
              Until you commit, Git can still bring it back (Revert).
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              onClick={async () => {
                if (deleting) await files.remove(deleting.path);
                setDeleting(null);
              }}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

function NameDialogView({
  dialog, taken, onClose, onSubmit,
}: {
  dialog: NameDialog | null;
  taken: ReadonlySet<string>;
  onClose: () => void;
  onSubmit: (d: NameDialog, name: string) => Promise<string | null>;
}) {
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const key = dialog ? `${dialog.kind}:${dialog.kind === "rename" ? dialog.node.path : dialog.dir}` : "";
  const [seenKey, setSeenKey] = useState(key);
  if (key !== seenKey) {
    setSeenKey(key);
    setName(dialog?.kind === "rename" ? baseName(dialog.node.path) : "");
    setError(null);
  }

  const title = dialog?.kind === "rename" ? `Rename ${dialog.node.name}` : dialog?.kind === "folder" ? "New folder" : "New file";
  const validation = name === "" ? null : validateNewName(name, { allowPath: dialog?.kind !== "rename" });
  const target = dialog ? joinPath(dialog.kind === "rename" ? parentDir(dialog.node.path) : dialog.dir, name.trim()) : "";
  const exists = dialog && name.trim() !== "" && taken.has(target) && !(dialog.kind === "rename" && dialog.node.path === target);

  return (
    <Dialog open={dialog !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!dialog) return;
            setBusy(true);
            const err = await onSubmit(dialog, name.trim());
            setBusy(false);
            if (err) setError(err);
            else onClose();
          }}
        >
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            <DialogDescription>
              {dialog?.kind === "rename" ? "Renaming moves it within its folder." : dialog?.dir ? `In ${dialog.dir}/` : "In the project root."}
            </DialogDescription>
          </DialogHeader>
          <div className="my-4 space-y-2">
            <Label htmlFor="dbt-file-name">Name</Label>
            <Input id="dbt-file-name" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
            {dialog && dialog.kind !== "rename" ? (
              <p className="text-xs text-muted-foreground">A path like models/staging/x.sql also creates its folders.</p>
            ) : null}
            {validation || exists || error ? (
              <p className="text-xs text-destructive">{validation ?? (exists ? `${target} already exists.` : error)}</p>
            ) : null}
          </div>
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={name.trim() === "" || !!validation || !!exists || busy}>
              {dialog?.kind === "rename" ? "Rename" : "Create"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
