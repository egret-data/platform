import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { RunErrorDescription } from "@/routes/dbt/runs/PipelineRunParts";
import { WAIT_OBJECT_PERMISSIONS_DOCS_URL } from "@/routes/dbt/pipelines/stepKinds";

afterEach(cleanup);

describe("RunErrorDescription", () => {
  const SENTENCES: Record<string, string> = {
    location_not_permitted:
      "The run-as service account of this environment lacks the platform storage:read permission. A platform admin must grant it (for example the data_steward role).",
    location_unknown: "This workspace has no storage connection with that name.",
    key_invalid: "The object key must be a plain path: no .. or empty segment, no backslash.",
    storage_unavailable: "The storage could not be reached after three tries. Check the storage connection, then rerun.",
  };

  for (const [code, sentence] of Object.entries(SENTENCES)) {
    it(`shows the sentence and the raw code for ${code}`, () => {
      render(<RunErrorDescription error={code} />);
      expect(screen.getByText(sentence)).toBeInTheDocument();
      expect(screen.getByTestId("run-error-code").textContent).toBe(code);
    });
  }

  it("links the docs section on wait.object permissions only for location_not_permitted", () => {
    render(<RunErrorDescription error="location_not_permitted" />);
    const link = screen.getByRole("link", { name: "Storage permissions for wait.object" });
    expect(link.getAttribute("href")).toBe(WAIT_OBJECT_PERMISSIONS_DOCS_URL);
    expect(link.getAttribute("target")).toBe("_blank");
    cleanup();
    render(<RunErrorDescription error="storage_unavailable" />);
    expect(screen.queryByRole("link", { name: "Storage permissions for wait.object" })).toBeNull();
    expect(screen.queryByTestId("run-error-docs")).toBeNull();
  });

  it("keeps an unknown code as the server's own text and shows no secondary code", () => {
    render(<RunErrorDescription error="some_unknown_code" />);
    expect(screen.getByText("some_unknown_code")).toBeInTheDocument();
    expect(screen.queryByTestId("run-error-code")).toBeNull();
    expect(screen.queryByTestId("run-error-docs")).toBeNull();
  });

  it("renders nothing for an empty or null error", () => {
    for (const error of ["", "   ", null, undefined]) {
      const { container } = render(<RunErrorDescription error={error} />);
      expect(container).toBeEmptyDOMElement();
      cleanup();
    }
  });
});
