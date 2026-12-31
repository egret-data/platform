import { describe, expect, it } from "vitest";
import { applyText, decodeMentions, encodeMentions, insertMention, mentionParts, mentionQuery, type MentionDraft } from "../mentionText";

const LAN = { id: "11111111-1111-1111-1111-111111111111", name: "Lan" };
const MINH = { id: "22222222-2222-2222-2222-222222222222", name: "Minh Trần" };
const draft = (text: string, spans: MentionDraft["spans"] = []): MentionDraft => ({ text, spans });

describe("mentionQuery", () => {
  it("finds @ at the start or after a space, up to the caret", () => {
    expect(mentionQuery("@la", 3, [])).toEqual({ start: 0, query: "la" });
    expect(mentionQuery("Hi @la", 6, [])).toEqual({ start: 3, query: "la" });
    expect(mentionQuery("Hi\n@", 4, [])).toEqual({ start: 3, query: "" });
    expect(mentionQuery("(@Lâ", 4, [])).toEqual({ start: 1, query: "Lâ" });
  });

  it("opens nothing inside a mail address or after a space in the query", () => {
    expect(mentionQuery("a@b.com", 7, [])).toBeNull();
    expect(mentionQuery("a@b", 3, [])).toBeNull();
    expect(mentionQuery("@la x", 5, [])).toBeNull();
    expect(mentionQuery("no at", 5, [])).toBeNull();
  });

  it("opens nothing inside a mention already made", () => {
    const d = insertMention(draft("@La"), { start: 0, end: 3 }, LAN);
    expect(mentionQuery(d.text, 3, d.spans)).toBeNull();
  });
});

describe("insertMention", () => {
  it("puts the name and a space in place of the typed query", () => {
    const d = insertMention(draft("Ask @la now"), { start: 4, end: 7 }, LAN);
    expect(d.text).toBe("Ask @Lan  now");
    expect(d.spans).toEqual([{ start: 4, end: 8, id: LAN.id, name: "Lan" }]);
  });

  it("moves later mentions along", () => {
    const one = insertMention(draft("@m and @l"), { start: 7, end: 9 }, LAN);
    const two = insertMention(one, { start: 0, end: 2 }, MINH);
    expect(two.text).toBe("@Minh Trần  and @Lan ");
    expect(two.spans.map(s => [s.start, s.end, s.name])).toEqual([
      [0, 10, "Minh Trần"],
      [16, 20, "Lan"],
    ]);
  });
});

describe("applyText", () => {
  const made = insertMention(draft("Hi @l ok"), { start: 3, end: 5 }, LAN); // "Hi @Lan  ok", span 3..7

  it("moves mentions after an edit before them", () => {
    const d = applyText(made, "Oh, Hi @Lan  ok", 4);
    expect(d.spans).toEqual([{ start: 7, end: 11, id: LAN.id, name: "Lan" }]);
  });

  it("keeps mentions before an edit after them", () => {
    expect(applyText(made, "Hi @Lan  okay", 13).spans).toEqual(made.spans);
  });

  it("typing right after or right before a mention keeps it", () => {
    expect(applyText(made, "Hi @Lan!  ok", 8).spans).toEqual(made.spans);
    expect(applyText(made, "Hi x@Lan  ok", 4).spans[0]).toMatchObject({ start: 4, end: 8 });
  });

  it("deleting a part of a mention removes it whole", () => {
    const back = applyText(made, "Hi @La  ok", 6);
    expect(back).toEqual({ text: "Hi   ok", spans: [] });
    const front = applyText(made, "Hi Lan  ok", 3);
    expect(front).toEqual({ text: "Hi   ok", spans: [] });
  });

  it("typing inside a mention removes the mention and keeps what was typed", () => {
    expect(applyText(made, "Hi @Lxan  ok", 6)).toEqual({ text: "Hi x  ok", spans: [] });
  });

  it("replacing a selection across a mention removes it whole", () => {
    expect(applyText(made, "HZan  ok", 2)).toEqual({ text: "HZ  ok", spans: [] });
  });

  it("clearing the text drops every mention", () => {
    expect(applyText(made, "", 0)).toEqual({ text: "", spans: [] });
  });
});

describe("encodeMentions and decodeMentions", () => {
  it("stores @[id] and lists each id once", () => {
    const one = insertMention(draft("@l"), { start: 0, end: 2 }, LAN);
    const two = insertMention(applyText(one, `${one.text}and @l`, one.text.length + 6), { start: one.text.length + 4, end: one.text.length + 6 }, LAN);
    expect(encodeMentions(two)).toEqual({ body: `@[${LAN.id}] and @[${LAN.id}] `, mentions: [LAN.id] });
  });

  it("leaves typed @[…] text alone when it is not a mention", () => {
    expect(encodeMentions(draft("see @[x]"))).toEqual({ body: "see @[x]", mentions: [] });
  });

  it("turns stored ids back into names, a missing person into Former user", () => {
    const d = decodeMentions(`Hi @[${LAN.id}], @[${MINH.id}]!`, [LAN]);
    expect(d.text).toBe("Hi @Lan, @Former user!");
    expect(d.spans).toEqual([
      { start: 3, end: 7, id: LAN.id, name: "Lan" },
      { start: 9, end: 21, id: MINH.id, name: "Former user" },
    ]);
    expect(encodeMentions(d).body).toBe(`Hi @[${LAN.id}], @[${MINH.id}]!`);
  });
});

describe("mentionParts", () => {
  it("splits a stored body into text and names, names as text", () => {
    const evil = { id: LAN.id, name: "<b>Lan</b>" };
    expect(mentionParts(`x @[${LAN.id}] y @[nope]`, [evil])).toEqual([
      { text: "x " },
      { text: "@<b>Lan</b>", mention: true },
      { text: " y @[nope]" },
    ]);
  });
});

describe("a wrong-shaped list of people never breaks the text", () => {
  it("treats a missing or odd list as no names", () => {
    const id = "11111111-1111-4111-8111-111111111111";
    expect(mentionParts(`@[${id}]`, undefined)).toEqual([{ text: "@Former user" }]);
    expect(mentionParts(`@[${id}]`, [null, { id, name: 5 }] as never)).toEqual([{ text: "@Former user" }]);
    expect(decodeMentions(`@[${id}]`, "x" as never).text).toBe("@Former user");
  });
});

describe("a person who left is plain text, not a mention", () => {
  const id = "11111111-1111-4111-8111-111111111111";
  it("a named member is a mention; a gone one, or one the server names Former user, is plain text", () => {
    expect(mentionParts(`@[${id}]`, [{ id, name: "Lan" }])).toEqual([{ text: "@Lan", mention: true }]);
    expect(mentionParts(`a @[${id}] b`, [])).toEqual([{ text: "a " }, { text: "@Former user" }, { text: " b" }]);
    expect(mentionParts(`@[${id}]`, [{ id, name: "Former user" }])).toEqual([{ text: "@Former user" }]);
  });
});
