import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { EditLease } from "../useEditLease";
import { EditControlBar } from "../EditControlBar";
import { EditRequestBanner } from "../EditRequestBanner";
import { editState } from "./fixtures";

type Bar = Parameters<typeof EditControlBar>[0]["lease"];
const lan = { id: "u2", name: "Lan" };

function lease(over: Partial<Bar> = {}): Bar {
  return {
    status: "free",
    who: null,
    handingTo: null,
    syncing: false,
    asked: false,
    notice: null,
    state: editState(),
    done: vi.fn(async () => undefined),
    takeOver: vi.fn(async () => undefined),
    ask: vi.fn(async () => undefined),
    cancelAsk: vi.fn(async () => undefined),
    moveHere: vi.fn(async () => undefined),
    dismissNotice: vi.fn(),
    ...over,
  } as Bar;
}
const buttons = () => screen.queryAllByRole("button").map(b => b.textContent);

describe("EditControlBar, one case per role", () => {
  it.each(["free", "unavailable", "starting"] as const)("%s shows nothing", status => {
    const { container } = render(<EditControlBar lease={lease({ status: status as EditLease["status"] })} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("the editor sees who they are and Done editing, which saves and releases", async () => {
    const l = lease({ status: "holder" });
    render(<EditControlBar lease={l} />);
    expect(screen.getByText("You are editing")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Done editing" }));
    expect(l.done).toHaveBeenCalledTimes(1);
  });

  it("a holder who is still loading the latest changes has no Done button", () => {
    render(<EditControlBar lease={lease({ status: "holder", syncing: true })} />);
    expect(screen.getByText("Getting the latest changes…")).toBeInTheDocument();
    expect(buttons()).toEqual([]);
  });

  it("the holder who is handing over sees whom and no button", () => {
    render(<EditControlBar lease={lease({ status: "handover", handingTo: "Lan" })} />);
    expect(screen.getByText("Handing control to Lan… saving your changes")).toBeInTheDocument();
    expect(buttons()).toEqual([]);
  });

  it("a reader sees who is editing and no button", () => {
    const state = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, can: { edit: false, take_over: false, comment: true } });
    render(<EditControlBar lease={lease({ status: "other", who: "Lan", state })} />);
    expect(screen.getByText("Lan is editing")).toBeInTheDocument();
    expect(buttons()).toEqual([]);
  });

  // The real server answers `can.edit` as "may type right now": false while someone else holds control. The bar asks the
  // workbook's own write permission instead (`canWrite`), so an editor can still ask and a reader still cannot.
  it("an editor is offered Ask to edit while the server says can.edit false (someone else holds control)", () => {
    const state = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, can: { edit: false, take_over: false, comment: false } });
    render(<EditControlBar lease={lease({ status: "other", who: "Lan", state })} canWrite />);
    expect(buttons()).toEqual(["Ask to edit"]);
  });

  it("a reader by permission gets no Ask to edit, whatever the state says", () => {
    const state = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, can: { edit: true, take_over: false, comment: false } });
    render(<EditControlBar lease={lease({ status: "other", who: "Lan", state })} canWrite={false} />);
    expect(buttons()).toEqual([]);
  });

  it("Edit here is offered in a second tab while the server says can.edit false", () => {
    const state = editState({ status: "held", holder: { user: { id: "u1", name: "Me" }, you: true, this_client: false }, can: { edit: false, take_over: false, comment: false } });
    render(<EditControlBar lease={lease({ status: "other_tab", state })} canWrite />);
    expect(buttons()).toEqual(["Edit here"]);
  });

  it("an editor who cannot take over can ask; asking turns into waiting with Cancel", async () => {
    const state = editState({ status: "held", holder: { user: lan, you: false, this_client: false } });
    const l = lease({ status: "other", who: "Lan", state });
    const { rerender } = render(<EditControlBar lease={l} />);
    expect(buttons()).toEqual(["Ask to edit"]);
    await userEvent.click(screen.getByRole("button", { name: "Ask to edit" }));
    expect(l.ask).toHaveBeenCalledTimes(1);
    const waiting = lease({ status: "other", who: "Lan", state, asked: true });
    rerender(<EditControlBar lease={waiting} />);
    expect(screen.getByText("Waiting for Lan to answer")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(waiting.cancelAsk).toHaveBeenCalledTimes(1);
  });

  it("the owner can take over, after a confirmation that names the holder; the keyboard reaches it", async () => {
    const state = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, can: { edit: true, take_over: true, comment: true } });
    const l = lease({ status: "other", who: "Lan", state });
    render(<EditControlBar lease={l} />);
    expect(buttons()).toEqual(["Take over"]);
    const u = userEvent.setup();
    await u.tab();
    expect(screen.getByRole("button", { name: "Take over" })).toHaveFocus();
    await u.keyboard("{Enter}");
    expect(l.takeOver).not.toHaveBeenCalled();
    expect(await screen.findByText("Take over from Lan?")).toBeInTheDocument();
    await u.click(screen.getAllByRole("button", { name: "Take over" }).at(-1)!);
    expect(l.takeOver).toHaveBeenCalledTimes(1);
  });

  it("Cancel in the confirmation takes nothing", async () => {
    const state = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, can: { edit: true, take_over: true, comment: true } });
    const l = lease({ status: "other", who: "Lan", state });
    render(<EditControlBar lease={l} />);
    await userEvent.click(screen.getByRole("button", { name: "Take over" }));
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(l.takeOver).not.toHaveBeenCalled();
  });

  it("a second tab of the same person is told and offered Edit here", async () => {
    const l = lease({ status: "other_tab" });
    render(<EditControlBar lease={l} />);
    expect(screen.getByText("You are editing in another tab")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Edit here" }));
    expect(l.moveHere).toHaveBeenCalledTimes(1);
  });

  it("a refusal shows as an alert that can be dismissed", async () => {
    const l = lease({ status: "other", who: "Lan", notice: "You cannot take over from this editor." });
    render(<EditControlBar lease={l} />);
    expect(screen.getByRole("alert")).toHaveTextContent("You cannot take over from this editor.");
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(l.dismissNotice).toHaveBeenCalledTimes(1);
  });
});

describe("EditRequestBanner (the holder)", () => {
  const ask = { id: "r1", user: lan, expires_in_ms: 50_000, can_start: false };

  it("announces each ask with role=status and offers both answers", async () => {
    const answer = vi.fn(async () => undefined);
    render(<EditRequestBanner requests={[ask, { ...ask, id: "r2", user: { id: "u3", name: "Bao" } }]} answer={answer} />);
    const banners = screen.getAllByRole("status");
    expect(banners).toHaveLength(2);
    expect(banners[0]).toHaveTextContent("Lan asks to edit");
    expect(banners[1]).toHaveTextContent("Bao asks to edit");
    await userEvent.click(screen.getAllByRole("button", { name: "Give control" })[0]!);
    expect(answer).toHaveBeenLastCalledWith("r1", true);
    await userEvent.click(screen.getAllByRole("button", { name: "Keep editing" })[1]!);
    expect(answer).toHaveBeenLastCalledWith("r2", false);
  });

  it("answers from the keyboard", async () => {
    const answer = vi.fn(async () => undefined);
    render(<EditRequestBanner requests={[ask]} answer={answer} />);
    const u = userEvent.setup();
    await u.tab();
    expect(screen.getByRole("button", { name: "Give control" })).toHaveFocus();
    await u.keyboard("{Enter}");
    expect(answer).toHaveBeenCalledWith("r1", true);
    await u.tab();
    expect(screen.getByRole("button", { name: "Keep editing" })).toHaveFocus();
    await u.keyboard(" ");
    expect(answer).toHaveBeenLastCalledWith("r1", false);
  });

  it("no ask, no banner", () => {
    const { container } = render(<EditRequestBanner requests={[]} answer={vi.fn()} />);
    expect(container).toBeEmptyDOMElement();
  });
});
