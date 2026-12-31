import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { render } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it } from "vitest";
import { PlanMarkdown } from "../PlanMarkdown";

// The server's own cases: the page draws a mention exactly where the server reads one.
const cases = JSON.parse(
  readFileSync(resolve(__dirname, "../../../../../../crates/egret-dbt/tests/fixtures/plan_mentions.json"), "utf8"),
) as { name: string; body: string; mentions: string[] }[];

const ID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

function show(body: string, names: (id: string) => string = () => "Minh") {
  // Every id in the text is offered, also those the server would not name: only the renderer decides.
  const mentions = [...new Set(body.match(ID) ?? [])].map((id) => ({ id, display_name: names(id), hint: null }));
  return render(
    <MemoryRouter>
      <PlanMarkdown text={body} ws="acme" mentions={mentions} />
    </MemoryRouter>,
  ).container;
}

const drawn = (el: Element) => [...new Set([...el.querySelectorAll("[data-mention]")].map((n) => n.getAttribute("data-mention")))];

describe("mentions in planning Markdown", () => {
  it.each(cases)("$name", ({ body, mentions }) => {
    expect(drawn(show(body))).toEqual(mentions);
  });

  const id = "11111111-1111-4111-8111-111111111111";

  it("shows a name as text, never as markup", () => {
    const el = show(`@[${id}]`, () => "<img src=x onerror=alert(1)> **x** EG-9");
    expect(el.querySelector("[data-mention]")).toHaveTextContent("@<img src=x onerror=alert(1)> **x** EG-9");
    expect(el.querySelector("img, strong, a")).toBeNull();
  });

  it("shows somebody who has left as plain text", () => {
    const el = show(`hi @[${id}]`, () => "Former member");
    expect(el).toHaveTextContent("hi @Former member");
    expect(drawn(el)).toEqual([]);
  });

  it("names people in a text too large to format", () => {
    const other = "22222222-2222-4222-8222-222222222222";
    const el = render(
      <MemoryRouter>
        <PlanMarkdown
          text={`${"> ".repeat(40)}hi @[${id}] and @[${other}]`}
          ws="acme"
          mentions={[{ id, display_name: "Minh", hint: null }]}
        />
      </MemoryRouter>,
    ).container;
    expect(el).toHaveTextContent("shown as plain text");
    expect(el).toHaveTextContent(`hi @Minh and @[${other}]`);
  });

  it("names people when the parsed text turns out too large", () => {
    const el = show(`${"a\n\n".repeat(11000)}hi @[${id}]`);
    expect(el).toHaveTextContent("shown as plain text");
    expect(el).toHaveTextContent("hi @Minh");
  });

  it("leaves a mark nobody was named for as written", () => {
    const el = render(
      <MemoryRouter>
        <PlanMarkdown text={`@[${id}]`} ws="acme" />
      </MemoryRouter>,
    ).container;
    expect(el).toHaveTextContent(`@[${id}]`);
  });
});

describe("marks in a long text", () => {
  const ID = "11111111-1111-4111-8111-111111111111";
  const mark = `@[${ID}]`;
  const repeated = (unit: string, len: number) => (unit + mark).repeat(Math.floor(len / (unit + mark).length));
  // Texts that once made a mark cost a scan of what came before it; `reading_mentions_grows_with_the_text` has them too.
  const texts: [string, (len: number) => string][] = [
    ["addresses, then marks", (len) => "http://a.".repeat(Math.floor(len / 18)) + "](x" + mark.repeat(Math.floor(len / 2 / mark.length))],
    ["open tags", (len) => repeated("<a", len)],
    ["link targets", (len) => repeated("](http://a", len)],
    ["CDATA openings", (len) => repeated("<![CDATA[", len)],
  ];
  // The best of a few runs, so that a busy machine does not decide.
  const work = (text: string) =>
    Math.min(
      ...[0, 1, 2].map(() => {
        const start = performance.now();
        const view = render(
          <MemoryRouter>
            <PlanMarkdown text={text} ws="acme" mentions={[{ id: ID, display_name: "Minh", hint: null }]} />
          </MemoryRouter>,
        );
        const took = performance.now() - start;
        view.unmount();
        return took;
      }),
    );

  it.each(texts)("cost grows with the text: %s", (_, make) => {
    // Below the floor a run is too short to compare. Four times the text, not sixteen times the work.
    const few = Math.max(work(make(15_000)), 100);
    expect(work(make(60_000))).toBeLessThan(few * 10);
  }, 120_000);
});
