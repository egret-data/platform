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

  it("leaves a mark nobody was named for as written", () => {
    const el = render(
      <MemoryRouter>
        <PlanMarkdown text={`@[${id}]`} ws="acme" />
      </MemoryRouter>,
    ).container;
    expect(el).toHaveTextContent(`@[${id}]`);
  });
});
