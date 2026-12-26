import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { Mention } from "@/api/generated/model";
import { MentionsMenu } from "../MentionsMenu";
import type { MentionsClient } from "../useMentions";

function mention(over: Partial<Mention> = {}): Mention {
  return { comment: "c1", thread: "t1", workbook: { id: "w1", name: "Sales Q4" }, author: { id: "u-lan", name: "Lan" }, at: "2026-12-25T09:00:00Z", read: false, ...over };
}

function client(over: Partial<MentionsClient> = {}): MentionsClient {
  return {
    list: vi.fn(async () => ({
      mentions: [mention(), mention({ comment: "c2", thread: "t2", workbook: { id: "w2", name: "Budget" }, author: { id: "u-minh", name: "Minh" }, read: true })],
      next: null,
      unread_count: 1,
    })),
    markRead: vi.fn(async () => undefined),
    ...over,
  };
}

function Where() {
  const l = useLocation();
  return <p data-testid="where">{`${l.pathname}${l.search}`}</p>;
}

function renderMenu(c: MentionsClient) {
  return render(
    <MemoryRouter initialEntries={["/explore/eng/sheets"]}>
      <Routes>
        <Route path="*" element={<><MentionsMenu ws="eng" client={c} /><Where /></>} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("MentionsMenu", () => {
  it("shows the unread count on its button", async () => {
    renderMenu(client());
    expect(await screen.findByRole("button", { name: "Mentions, 1 unread" })).toBeInTheDocument();
  });

  it("has no count when everything is read", async () => {
    renderMenu(client({ list: vi.fn(async () => ({ mentions: [mention({ read: true })], next: null, unread_count: 0 })) }));
    expect(await screen.findByRole("button", { name: "Mentions" })).toBeInTheDocument();
  });

  it("lists author, workbook and time, and no comment text", async () => {
    renderMenu(client());
    await userEvent.click(await screen.findByRole("button", { name: /^Mentions/ }));
    const items = await screen.findAllByRole("link");
    expect(items.map(i => i.textContent)).toEqual([expect.stringContaining("Lan mentioned you in Sales Q4"), expect.stringContaining("Minh mentioned you in Budget")]);
    expect(items[0]).toHaveAccessibleName(expect.stringMatching(/^Unread: Lan mentioned you in Sales Q4/));
  });

  it("opening one marks only that one as read and goes to its thread", async () => {
    const c = client();
    renderMenu(c);
    await userEvent.click(await screen.findByRole("button", { name: /^Mentions/ }));
    await userEvent.click(await screen.findByRole("link", { name: /Lan mentioned you/ }));
    expect(c.markRead).toHaveBeenCalledTimes(1);
    expect(c.markRead).toHaveBeenCalledWith(["c1"]);
    expect(screen.getByTestId("where")).toHaveTextContent("/explore/eng/sheets/w1?comment=t1");
    await waitFor(() => expect(screen.getByRole("button", { name: "Mentions" })).toBeInTheDocument());
  });

  it("names are text, never markup", async () => {
    const { container } = renderMenu(client({ list: vi.fn(async () => ({ mentions: [mention({ author: { id: "x", name: "<img src=x onerror=alert(1)>" }, workbook: { id: "w1", name: "<b>wb</b>" } })], next: null, unread_count: 1 })) }));
    await userEvent.click(await screen.findByRole("button", { name: /^Mentions/ }));
    await screen.findByRole("link");
    expect(document.body.querySelector("img, b")).toBeNull();
    expect(container).toBeTruthy();
  });

  it("is hidden while the person has no mentions at all (empty list, unread_count 0)", async () => {
    const c = client({ list: vi.fn(async () => ({ mentions: [], next: null, unread_count: 0 })) });
    renderMenu(c);
    await waitFor(() => expect(c.list).toHaveBeenCalled());
    await new Promise(r => setTimeout(r, 30));
    expect(screen.queryByRole("button", { name: /^Mentions/ })).toBeNull();
  });

  it("loads more", async () => {
    const list = vi.fn(async (q: { cursor?: string }) => (q.cursor ? { mentions: [mention({ comment: "c9", thread: "t9" })], next: null, unread_count: 2 } : { mentions: [mention()], next: "n1", unread_count: 2 }));
    renderMenu(client({ list }));
    await userEvent.click(await screen.findByRole("button", { name: /^Mentions/ }));
    await userEvent.click(await screen.findByRole("button", { name: "Load more" }));
    await waitFor(() => expect(screen.getAllByRole("link")).toHaveLength(2));
  });

  it.each([
    ["a 501", async () => Promise.reject(new ApiError(501, "x", "not_implemented"))],
    ["a 404 (no mentions route yet)", async () => Promise.reject(new ApiError(404, "x", "not_found"))],
    ["a wrong shape", async () => ({ items: [] })],
  ])("%s shows nothing", async (_what, list) => {
    const c = client({ list: vi.fn(list) as MentionsClient["list"] });
    renderMenu(c);
    await waitFor(() => expect(c.list).toHaveBeenCalled());
    await new Promise(r => setTimeout(r, 0));
    expect(screen.queryByRole("button", { name: /Mentions/ })).toBeNull();
  });

  it("a load error is said in words inside the list", async () => {
    renderMenu(client({ list: vi.fn(async () => Promise.reject(new ApiError(500, "secret server words", "internal"))) }));
    await userEvent.click(await screen.findByRole("button", { name: "Mentions" }));
    expect(await screen.findByText("Mentions could not be loaded.")).toBeInTheDocument();
    expect(screen.queryByText(/secret server words/)).toBeNull();
  });
});
