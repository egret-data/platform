import { useState, useEffect, useRef, type ReactNode } from "react";
import { useLocation } from "react-router-dom";
import { Header } from "./Header";
import { Sidebar, useNavGroups } from "./Sidebar";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/ui/sheet";
import { PHONE_VIEWPORT_PX, SIDEBAR_RAIL_BELOW_PX, useIsNarrowViewport } from "@/lib/useIsNarrowViewport";

const STORAGE_KEY = "egret:sidebar-collapsed";

// Node 25+ ships its own `localStorage` global that is undefined without --localstorage-file and
// shadows jsdom's; a blocked storage (private mode, sandboxed iframe) throws. Neither may break the shell.
function readCollapsed(): boolean {
  try {
    return globalThis.localStorage?.getItem(STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function writeCollapsed(collapsed: boolean): void {
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, collapsed ? "1" : "0");
  } catch {
    // The preference just does not persist.
  }
}

export function AppShell({ children }: { children: ReactNode }) {
  const [collapsed, setCollapsed] = useState<boolean>(readCollapsed);

  useEffect(() => {
    writeCollapsed(collapsed);
  }, [collapsed]);

  const narrow = useIsNarrowViewport(SIDEBAR_RAIL_BELOW_PX);
  // Below 640px there is no rail at all: the navigation is a drawer opened from the header's
  // menu button, so the page keeps the whole width (the rail plus two nested paddings left a
  // 390px phone 246px of content).
  const phone = useIsNarrowViewport(PHONE_VIEWPORT_PX);
  // No nav items (a refusal page): `Sidebar` renders nothing, so the menu button would open an empty drawer.
  const hasNav = useNavGroups().groups.length > 0;
  const [navOpen, setNavOpen] = useState(false);
  const menuRef = useRef<HTMLButtonElement>(null);
  const pathname = useLocation().pathname;
  // Following a link in the drawer ends the visit to it; and a window widened past the phone
  // breakpoint must not leave an open drawer behind.
  useEffect(() => setNavOpen(false), [pathname, phone]);
  // The stored preference is a desktop preference; below 1024px there is no room for the
  // expanded rail regardless of what the user last chose on a wide screen (KI-234). Only the
  // rendered value is overridden — `collapsed`, and so localStorage, is left alone, so a phone
  // visit does not rewrite the preference the user set on their desktop. The toggle is hidden
  // there: it could change nothing.
  const effectiveCollapsed = narrow || collapsed;

  // `h-full` (not `h-screen`): the viewport-height div now lives one level up, in
  // `RequireAuth` (see its docstring) — it wraps `ImpersonationBanner` plus this
  // shell in a single `h-screen` flex column so the banner never doubles the
  // viewport height. This shell just fills whatever height that wrapper gives it.
  return (
    <TooltipProvider delayDuration={300}>
      <div className="flex h-full flex-col bg-background">
        <Header onOpenNav={phone && hasNav ? () => setNavOpen(true) : undefined} menuRef={menuRef} />
        <div className="flex min-h-0 flex-1">
          {phone ? (
            <Sheet open={navOpen} onOpenChange={setNavOpen}>
              <SheetContent side="left" className="max-w-[18rem] gap-1 p-3" aria-describedby="app-nav-desc"
                // Radix hands focus back only to a `Trigger`; the menu button is not one.
                onCloseAutoFocus={(e) => { e.preventDefault(); menuRef.current?.focus(); }}>
                <SheetTitle className="px-3 pt-1 text-base">Navigation</SheetTitle>
                <SheetDescription id="app-nav-desc" className="sr-only">Pages in this area</SheetDescription>
                <div className="min-h-0 flex-1 overflow-y-auto">
                  <Sidebar collapsed={false} drawer />
                </div>
              </SheetContent>
            </Sheet>
          ) : (
            <Sidebar
              collapsed={effectiveCollapsed}
              onToggle={narrow ? undefined : () => setCollapsed((c) => !c)}
            />
          )}
          {/* `p-0` on a phone: the page's own `PageContainer` pads it (`p-3`), so the two are
              not nested. From `sm` up it is the `p-6` it always was. */}
          <main className="min-w-0 flex-1 overflow-auto p-0 sm:p-6">{children}</main>
        </div>
        <footer className="shrink-0 border-t border-border bg-card px-4 py-2 text-center text-xs text-muted-foreground">
          © {new Date().getFullYear()} Egret
        </footer>
      </div>
    </TooltipProvider>
  );
}
