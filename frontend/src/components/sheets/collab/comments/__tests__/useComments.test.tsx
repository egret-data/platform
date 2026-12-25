import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { CommentPage, CommentThread } from "@/api/generated/model";
import { commentErrorText, useComments, type CommentsClient } from "../useComments";
import { comment, page, thread } from "./fixtures";

function fakeClient(over: Partial<CommentsClient> = {}): CommentsClient {
  return {
    list: vi.fn(async () => page([])),
    create: vi.fn(async body => thread({ place: body.anchor.kind === "cell" ? { r: body.anchor.r, c: body.anchor.c } : { kind: "row", r: body.anchor.kind === "row" ? body.anchor.r : 0, c: null }, comments: [comment({ body: body.body })] })),
    reply: vi.fn(async (_t, body) => comment({ body: body.body })),
    edit: vi.fn(async (_t, _c, body) => comment({ body: body.body, edited_at: "2026-12-25T10:00:00Z" })),
    remove: vi.fn(async () => undefined),
    resolve: vi.fn(async (t: string, resolved: boolean) => thread({ id: t, resolved: resolved ? { by: { id: "u", name: "Lan" }, at: "2026-12-25T10:00:00Z" } : null })),
    ...over,
  };
}

const err = (status: number, code: string, body: Record<string, unknown> = {}) => new ApiError(status, "server words", code, { code, ...body });

function setup(client: CommentsClient, canComment = true, rev = 7) {
  return renderHook(({ can, layoutRev }: { can: boolean; layoutRev: number }) => useComments({ client, canComment: can, layoutRev, rev: () => rev }), {
    initialProps: { can: canComment, layoutRev: 1 },
  });
}

describe("useComments: availability", () => {
  it("a 501 leaves no comments UI and no error", async () => {
    const client = fakeClient({ list: vi.fn(async () => Promise.reject(err(501, "not_implemented"))) });
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("unavailable"));
    expect(result.current.visible).toBe(false);
    expect(result.current.error).toBeNull();
  });

  it.each([{}, null, "<html>", { threads: "x" }])("an answer that is not a comment page (%j) acts like a 501 and never throws", async body => {
    const client = fakeClient({ list: vi.fn(async () => body as unknown as CommentPage) });
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("unavailable"));
    expect(result.current.visible).toBe(false);
    expect(result.current.error).toBeNull();
  });

  it("is hidden when the person cannot comment and there are no threads", async () => {
    const { result } = setup(fakeClient(), false);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(result.current.visible).toBe(false);
  });

  it("shows threads to a reader who cannot comment", async () => {
    const { result } = setup(fakeClient({ list: vi.fn(async () => page([thread()])) }), false);
    await waitFor(() => expect(result.current.visible).toBe(true));
  });

  it("shows the box to a person who may comment on a workbook without threads", async () => {
    const { result } = setup(fakeClient(), true);
    await waitFor(() => expect(result.current.visible).toBe(true));
  });

  it("any other failure to list is an error, not a hidden pane", async () => {
    const client = fakeClient({ list: vi.fn(async () => Promise.reject(err(500, "internal"))) });
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("error"));
    expect(result.current.error).toBe("The comments could not be loaded.");
  });
});

describe("useComments: create", () => {
  it("creates on a cell with the revision on screen and lists the new thread", async () => {
    const client = fakeClient();
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    let answer: string | null = "x";
    await act(async () => {
      answer = await result.current.create({ kind: "cell", tab: "s1", r: 2, c: 3 }, "Why so high?");
    });
    expect(answer).toBeNull();
    expect(client.create).toHaveBeenCalledWith({ rev: 7, anchor: { kind: "cell", tab: "s1", r: 2, c: 3 }, body: "Why so high?", mentions: [] });
    expect(result.current.open.map(t => t.comments[0]!.body)).toEqual(["Why so high?"]);
    expect(result.current.openCount).toBe(1);
  });

  it("creates on a row", async () => {
    const client = fakeClient();
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    await act(async () => {
      await result.current.create({ kind: "row", tab: "s1", r: 4 }, "Row note");
    });
    expect(client.create).toHaveBeenCalledWith(expect.objectContaining({ anchor: { kind: "row", tab: "s1", r: 4 } }));
    expect(result.current.open[0]!.anchor.kind).toBe("row");
  });

  it("place_moved answers the §9.4 sentence and reloads the threads", async () => {
    const client = fakeClient({ create: vi.fn(async () => Promise.reject(err(409, "place_moved", { layout_rev: 3 }))) });
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    let answer: string | null = null;
    await act(async () => {
      answer = await result.current.create({ kind: "cell", tab: "s1", r: 0, c: 0 }, "x");
    });
    expect(answer).toBe("The sheet changed while you were writing. Pick the cell again.");
    await waitFor(() => expect(client.list).toHaveBeenCalledTimes(2));
  });

  it("an empty or blank text is not sent", async () => {
    const client = fakeClient();
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    let answer: string | null = null;
    await act(async () => {
      answer = await result.current.create({ kind: "cell", tab: "s1", r: 0, c: 0 }, "   ");
    });
    expect(answer).toBe("Write a comment first.");
    expect(client.create).not.toHaveBeenCalled();
  });

  it("4,000 emoji are 4,000 characters, as the server counts them, and are sent; 4,001 are not", async () => {
    const client = fakeClient();
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    let answer: string | null = "x";
    await act(async () => {
      answer = await result.current.create({ kind: "cell", tab: "s1", r: 0, c: 0 }, "😀".repeat(4000));
    });
    expect(answer).toBeNull();
    expect(client.create).toHaveBeenCalledTimes(1);
    await act(async () => {
      answer = await result.current.create({ kind: "cell", tab: "s1", r: 0, c: 0 }, "😀".repeat(4001));
    });
    expect(answer).toBe("A comment can have at most 4,000 characters.");
    expect(client.create).toHaveBeenCalledTimes(1);
  });

  it("a text over 4,000 characters is not sent", async () => {
    const client = fakeClient();
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    let answer: string | null = null;
    await act(async () => {
      answer = await result.current.create({ kind: "cell", tab: "s1", r: 0, c: 0 }, "a".repeat(4001));
    });
    expect(answer).toBe("A comment can have at most 4,000 characters.");
    expect(client.create).not.toHaveBeenCalled();
  });
});

describe("useComments: list, refresh and paging", () => {
  it("pages with the cursor and keeps the earlier threads", async () => {
    const first = thread();
    const second = thread();
    const list = vi.fn(async (q: { status: string; cursor?: string }) => (q.cursor === "p2" ? page([second]) : page([first], "p2")));
    const { result } = setup(fakeClient({ list }));
    await waitFor(() => expect(result.current.openNext).toBe("p2"));
    await act(async () => {
      await result.current.loadMore("open");
    });
    expect(list).toHaveBeenLastCalledWith({ status: "open", cursor: "p2" });
    expect(result.current.open.map(t => t.id)).toEqual([first.id, second.id]);
    expect(result.current.openNext).toBeNull();
  });

  it("loads resolved threads only when asked", async () => {
    const done = thread({ resolved: { by: { id: "u", name: "Lan" }, at: "2026-12-25T10:00:00Z" } });
    const list = vi.fn(async (q: { status: string }) => (q.status === "resolved" ? page([done]) : page([])));
    const { result } = setup(fakeClient({ list }));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(result.current.resolved).toBeNull();
    await act(async () => {
      await result.current.loadResolved();
    });
    expect(list).toHaveBeenLastCalledWith({ status: "resolved" });
    expect(result.current.resolved!.map(t => t.id)).toEqual([done.id]);
  });

  it("reloads when the layout revision moves (an insert by the editor)", async () => {
    const list = vi.fn(async () => page([thread({ place: { r: 4, c: 2 } })]));
    const { result, rerender } = setup(fakeClient({ list }));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    list.mockImplementationOnce(async () => page([thread({ place: { r: 5, c: 2 } })]));
    rerender({ can: true, layoutRev: 2 });
    await waitFor(() => expect(result.current.open[0]!.anchor.r).toBe(5));
  });

  it("refresh() reloads (the stream's comments event)", async () => {
    const list = vi.fn(async () => page([]));
    const { result } = setup(fakeClient({ list }));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    act(() => result.current.refresh());
    await waitFor(() => expect(list).toHaveBeenCalledTimes(2));
  });
});

describe("useComments: replies and resolving", () => {
  it("adds a reply to its thread", async () => {
    const t = thread();
    const { result } = setup(fakeClient({ list: vi.fn(async () => page([t])) }));
    await waitFor(() => expect(result.current.open).toHaveLength(1));
    await act(async () => {
      await result.current.reply(t.id, "Fixed");
    });
    expect(result.current.open[0]!.comments.map(c => c.body)).toEqual(["Check this total", "Fixed"]);
  });

  it("a full thread answers the thread sentence, a full workbook the limit sentence", () => {
    expect(commentErrorText(err(409, "comment_limit", { limit: 100 }), "reply")).toBe("This thread is full.");
    expect(commentErrorText(err(409, "comment_limit", { limit: 1000 }), "create")).toBe("This workbook has reached its limit of 1000 comment threads.");
  });

  it("resolving moves the thread out of the open list", async () => {
    const t = thread();
    const { result } = setup(fakeClient({ list: vi.fn(async () => page([t])) }));
    await waitFor(() => expect(result.current.open).toHaveLength(1));
    await act(async () => {
      await result.current.resolve(t.id, true);
    });
    expect(result.current.open).toHaveLength(0);
    expect(result.current.openCount).toBe(0);
  });

  it("deleting a first comment that has replies leaves the tombstone the server sends back", async () => {
    const first = comment({ body: "first" });
    const t: CommentThread = thread({ comments: [first, comment({ body: "reply" })] });
    const after = { ...t, comments: [{ ...first, body: "", deleted: true }, t.comments[1]!] };
    const client = fakeClient({ list: vi.fn(async () => page([t])) });
    const { result } = setup(client);
    await waitFor(() => expect(result.current.open).toHaveLength(1));
    (client.list as ReturnType<typeof vi.fn>).mockImplementationOnce(async () => page([after]));
    await act(async () => {
      await result.current.remove(t.id, first.id);
    });
    expect(client.remove).toHaveBeenCalledWith(t.id, first.id);
    await waitFor(() => expect(result.current.open[0]!.comments[0]!.deleted).toBe(true));
  });
});

describe("commentErrorText", () => {
  it("uses the exact §9.4 sentences, never the server's words", () => {
    expect(commentErrorText(err(429, "comment_rate"), "create")).toBe("Too many comments in a short time. Wait a minute.");
    expect(commentErrorText(err(404, "comment_gone"), "reply")).toBe("This comment was deleted, or you cannot see its row.");
    expect(commentErrorText(err(403, "comment_forbidden"), "create")).toBe("You cannot comment in this workbook.");
    expect(commentErrorText(err(400, "mention_no_access"), "create")).toBe("Someone you mentioned cannot open this workbook.");
    expect(commentErrorText(new TypeError("Failed to fetch"), "create")).toBe("The comment was not sent. Check your connection and try again.");
    expect(commentErrorText(err(500, "internal"), "create")).toBe("The comment was not saved. Try again.");
  });
});

describe("useComments: mentions", () => {
  const ID = "11111111-1111-4111-8111-111111111111";
  const anchor = { kind: "cell" as const, tab: "s1", r: 1, c: 1 };

  it("sends the mentioned ids with a new thread, a reply and an edit", async () => {
    const client = fakeClient();
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    await act(async () => void (await result.current.create(anchor, `@[${ID}] look`, [ID])));
    expect(client.create).toHaveBeenCalledWith({ rev: 7, anchor, body: `@[${ID}] look`, mentions: [ID] });
    await act(async () => void (await result.current.reply("t1", `ok @[${ID}]`, [ID])));
    expect(client.reply).toHaveBeenCalledWith("t1", { body: `ok @[${ID}]`, mentions: [ID] });
    await act(async () => void (await result.current.edit("t1", "c1", "plain", [])));
    expect(client.edit).toHaveBeenCalledWith("t1", "c1", { body: "plain", mentions: [] });
  });

  it("mention_no_access answers the §9.4 sentence and keeps the draft", async () => {
    const client = fakeClient({ create: vi.fn(async () => Promise.reject(err(400, "mention_no_access"))) });
    const { result } = setup(client);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    const draft = { text: "@Lan look", spans: [{ start: 0, end: 4, id: ID, name: "Lan" }] };
    act(() => result.current.setDraftDoc(draft));
    let answer: string | null = null;
    await act(async () => void (answer = await result.current.create(anchor, `@[${ID}] look`, [ID])));
    expect(answer).toBe("Someone you mentioned cannot open this workbook.");
    expect(result.current.draftDoc).toEqual(draft);
    expect(result.current.draft).toBe("@Lan look");
  });

  it("setDraft('') also forgets the mentions", async () => {
    const { result } = setup(fakeClient());
    act(() => result.current.setDraftDoc({ text: "@Lan", spans: [{ start: 0, end: 4, id: ID, name: "Lan" }] }));
    act(() => result.current.setDraft(""));
    expect(result.current.draftDoc).toEqual({ text: "", spans: [] });
  });

  it("finds people with the server's answer, at most ten, dropping entries that are not people", async () => {
    const people = Array.from({ length: 12 }, (_, i) => ({ id: `00000000-0000-4000-8000-0000000000${String(i).padStart(2, "0")}`, name: `P${i}`, hint: i === 0 ? "p.zero" : null }));
    const candidates = vi.fn(async () => ({ people: [{ id: 5, name: "bad" }, { id: ID }, ...people] }));
    const { result } = setup(fakeClient({ candidates }));
    await waitFor(() => expect(result.current.findPeople).not.toBeNull());
    const signal = new AbortController().signal;
    const found = await result.current.findPeople!("p", signal);
    expect(candidates).toHaveBeenCalledWith("p", signal);
    expect(found).toEqual(people.slice(0, 10));
  });

  it.each([
    ["a 501", async () => Promise.reject(err(501, "not_implemented"))],
    ["a wrong shape", async () => ({ nobody: [] })],
    ["an HTML page", async () => "<html>"],
  ])("%s turns the picker off and answers null", async (_what, impl) => {
    const { result } = setup(fakeClient({ candidates: vi.fn(impl) as unknown as CommentsClient["candidates"] }));
    await waitFor(() => expect(result.current.findPeople).not.toBeNull());
    let found: unknown = "unset";
    await act(async () => void (found = await result.current.findPeople!("l", new AbortController().signal)));
    expect(found).toBeNull();
    expect(result.current.findPeople).toBeNull();
  });

  it("another failure throws, so the picker can say so", async () => {
    const { result } = setup(fakeClient({ candidates: vi.fn(async () => Promise.reject(err(500, "internal"))) }));
    await waitFor(() => expect(result.current.findPeople).not.toBeNull());
    await expect(result.current.findPeople!("l", new AbortController().signal)).rejects.toBeInstanceOf(ApiError);
  });

  it("has no picker when the client cannot find people", async () => {
    const { result } = setup(fakeClient());
    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(result.current.findPeople).toBeNull();
  });
});
