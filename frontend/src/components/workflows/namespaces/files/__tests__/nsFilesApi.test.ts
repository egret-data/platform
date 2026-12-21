import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { fileErrorMessage } from "../nsFilesApi";

describe("fileErrorMessage", () => {
  it("drops the server's `conflict: ` prefix from a 409's sentence", () => {
    const e = new ApiError(409, "conflict: a directory exists at '/scripts/'");
    expect(fileErrorMessage(e, "The file was not saved")).toBe(
      "The file was not saved: a directory exists at '/scripts/'. Choose another path, or change what is there first.",
    );
  });

  it("never composes a 500 body into the message", () => {
    const e = new ApiError(500, '{"error":"pq: relation \\"x\\" does not exist"}', undefined, undefined, "req-1");
    const msg = fileErrorMessage(e, "The file was not saved");
    expect(msg).toBe(`The file was not saved: ${SERVER_ERROR_TEXT} (Request id: req-1)`);
    expect(msg).not.toContain("pq:");
  });

  it("keeps a readable 503 sentence and still says the store is unavailable", () => {
    const e = new ApiError(503, "storage unavailable");
    expect(fileErrorMessage(e, "The file was not saved")).toBe(
      "The file was not saved: storage unavailable. The store is unavailable; try again in a moment.",
    );
  });

  it("replaces a raw 503 body with the shared sentence", () => {
    const e = new ApiError(503, "<html><body>503 Service Unavailable</body></html>");
    const msg = fileErrorMessage(e, "The file was not saved");
    expect(msg).toBe(`The file was not saved: ${SERVER_ERROR_TEXT} The store is unavailable; try again in a moment.`);
    expect(msg).not.toContain("<html>");
  });
});
