import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

const smtpMock = vi.fn();
const saveMutate = vi.fn().mockResolvedValue({});
const testMutate = vi.fn().mockResolvedValue({ ok: true, sent_to: ["a@b.c"] });
const deleteMutate = vi.fn().mockResolvedValue({});
const slackMock = vi.fn();
const slackSave = vi.fn().mockResolvedValue({});
const slackRemove = vi.fn().mockResolvedValue({});

vi.mock("@/api/notifications", async (orig) => ({
  ...(await orig<Record<string, unknown>>()),
  useSmtpConfig: () => smtpMock(),
  useSmtpMutations: () => ({
    save: { mutateAsync: saveMutate, isPending: false },
    sendTest: { mutateAsync: testMutate, isPending: false },
    remove: { mutateAsync: deleteMutate, isPending: false },
  }),
  useSlackConfig: () => slackMock(),
  useSlackMutations: () => ({
    save: { mutateAsync: slackSave, isPending: false },
    remove: { mutateAsync: slackRemove, isPending: false },
  }),
}));

import Notifications from "@/routes/explore/settings/Notifications";

const CONFIGURED = {
  host: "smtp.example.com",
  port: 587,
  username: "mailer",
  from_address: "alerts@example.com",
  from_name: "Egret",
  tls_mode: "starttls" as const,
  has_password: true,
  updated_at: "2026-08-11T09:00:00Z",
};

function renderPage() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/settings/notifications"]}>
          <Routes>
            <Route
              path="/explore/:workspace/settings/notifications"
              element={<Notifications />}
            />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  smtpMock.mockReturnValue({ data: CONFIGURED, isLoading: false, isError: false });
  // Unconfigured by default — the ordinary starting state of a workspace.
  slackMock.mockReturnValue({ data: undefined, isLoading: false, isError: false });
});

describe("Workspace settings — Notifications", () => {
  // KI-396: a non-admin opening the URL gets the in-section 403, not the form over a load error.
  it("shows the 403 panel, not the form or a load error, when the read is refused", () => {
    smtpMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: Object.assign(new Error("forbidden"), { status: 403 }),
    });
    renderPage();
    expect(screen.getByText(/403/)).toBeInTheDocument();
    expect(screen.getByText(/Only a workspace admin can change notification settings/)).toBeInTheDocument();
    expect(screen.queryByLabelText(/smtp host/i)).not.toBeInTheDocument();
    expect(screen.queryByTestId("smtp-load-error")).not.toBeInTheDocument();
    expect(screen.queryByText(/Couldn.t load the notification settings/)).not.toBeInTheDocument();
  });

  it("a 500 on the read still shows the load error with Retry (not mistaken for a 403)", () => {
    smtpMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: Object.assign(new Error("boom"), { status: 500 }),
    });
    renderPage();
    expect(screen.getByTestId("smtp-load-error")).toBeInTheDocument();
    expect(screen.queryByText(/403/)).not.toBeInTheDocument();
  });

  it("shows the stored settings without ever rendering a password value", () => {
    // The server never sends one; the field must therefore start empty rather
    // than showing dots that imply the real password is present and editable.
    renderPage();
    expect(screen.getByLabelText(/smtp host/i)).toHaveValue("smtp.example.com");
    expect(screen.getByLabelText(/port/i)).toHaveValue(587);
    expect(screen.getByLabelText(/from address/i)).toHaveValue("alerts@example.com");
    expect(screen.getByLabelText(/^password$/i)).toHaveValue("");
  });

  it("says a password is stored, so a blank field is not read as 'none set'", () => {
    renderPage();
    expect(screen.getByText(/password is set/i)).toBeInTheDocument();
  });

  it("omits the password from the save when the field is untouched", async () => {
    // If a blank field meant "clear it", every unrelated edit would silently
    // break sending. The body must carry no password key at all.
    const user = userEvent.setup();
    renderPage();
    await user.clear(screen.getByLabelText(/smtp host/i));
    await user.type(screen.getByLabelText(/smtp host/i), "smtp2.example.com");
    await user.click(screen.getByRole("button", { name: /^save$/i }));

    await waitFor(() => expect(saveMutate).toHaveBeenCalled());
    const body = saveMutate.mock.calls[0][0];
    expect(body.host).toBe("smtp2.example.com");
    expect("password" in body).toBe(false);
  });

  it("sends the password only when the user typed one", async () => {
    const user = userEvent.setup();
    renderPage();
    await user.type(screen.getByLabelText(/^password$/i), "new-secret");
    await user.click(screen.getByRole("button", { name: /^save$/i }));

    await waitFor(() => expect(saveMutate).toHaveBeenCalled());
    expect(saveMutate.mock.calls[0][0].password).toBe("new-secret");
  });

  it("offers a test send and reports what the relay said on failure", async () => {
    // The button is the only thing that distinguishes 'configured' from
    // 'configured correctly', so its failure has to be legible.
    const user = userEvent.setup();
    testMutate.mockRejectedValueOnce(
      Object.assign(new Error("bad"), {
        body: { error: "smtp transport: connection refused" },
      }),
    );
    renderPage();
    await user.click(screen.getByRole("button", { name: /send test/i }));

    await waitFor(() =>
      expect(screen.getByText(/connection refused/i)).toBeInTheDocument(),
    );
  });

  it("confirms a successful test send", async () => {
    const user = userEvent.setup();
    renderPage();
    await user.click(screen.getByRole("button", { name: /send test/i }));
    await waitFor(() => expect(testMutate).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByText(/test message sent/i)).toBeInTheDocument());
  });

  it("renders an unconfigured workspace as an empty form, not an error", async () => {
    // A 204 from the API means 'not set up yet', which is the normal starting
    // state for every workspace — showing it as a failure would be wrong.
    smtpMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: false,
      refetch: vi.fn(),
    });
    renderPage();
    expect(screen.getByLabelText(/smtp host/i)).toHaveValue("");
    expect(screen.queryByText(/couldn't load/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/password is set/i)).not.toBeInTheDocument();
    // Loaded, just empty: there is nothing to overwrite, so Save is available.
    expect(screen.getByRole("button", { name: /^save$/i })).toBeEnabled();
  });

  // N-4. The form used to render after a failed read exactly as it does for an
  // unconfigured workspace, with Save enabled — so submitting it wrote blanks
  // over a working relay. A failed read is not an empty form.
  it("a failed load says so and keeps Save disabled until the data is there", async () => {
    const refetch = vi.fn();
    smtpMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      refetch,
    });
    renderPage();

    expect(screen.getByTestId("smtp-load-error")).toHaveTextContent(
      /couldn't load the notification settings/i,
    );
    expect(screen.getByRole("button", { name: /^save$/i })).toBeDisabled();

    await userEvent.setup().click(screen.getByRole("button", { name: /retry/i }));
    expect(refetch).toHaveBeenCalled();
  });

  it("Save stays disabled while the settings are still loading", () => {
    smtpMock.mockReturnValue({
      data: undefined,
      isLoading: true,
      isError: false,
      refetch: vi.fn(),
    });
    renderPage();
    expect(screen.getByRole("button", { name: /^save$/i })).toBeDisabled();
  });

  // L1: an error on a background refetch must not throw away settings that
  // already loaded. The cached data is still what the user sees and edits, so
  // Save stays usable and no load-error state replaces the form.
  it("a failed refetch keeps the loaded settings and Save usable", async () => {
    const refetch = vi.fn();
    smtpMock.mockReturnValue({
      data: CONFIGURED,
      isLoading: false,
      isError: true,
      refetch,
    });
    slackMock.mockReturnValue({
      data: { has_token: true, default_channel: "#ops", updated_at: "2026-08-11T09:00:00Z" },
      isLoading: false,
      isError: true,
      refetch,
    });
    const user = userEvent.setup();
    renderPage();

    expect(screen.queryByTestId("smtp-load-error")).not.toBeInTheDocument();
    expect(screen.queryByTestId("slack-load-error")).not.toBeInTheDocument();
    expect(screen.getByLabelText(/smtp host/i)).toHaveValue("smtp.example.com");
    expect(screen.getByRole("button", { name: /^save$/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /save slack settings/i })).toBeEnabled();

    await user.click(screen.getByRole("button", { name: /^save$/i }));
    await waitFor(() => expect(saveMutate).toHaveBeenCalled());
  });

  it("cannot send a test before anything is saved", () => {
    smtpMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: false,
      refetch: vi.fn(),
    });
    renderPage();
    expect(screen.getByRole("button", { name: /send test/i })).toBeDisabled();
  });

  it("a failed Slack load says so and keeps its Save disabled", () => {
    slackMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      refetch: vi.fn(),
    });
    renderPage();

    expect(screen.getByTestId("slack-load-error")).toHaveTextContent(
      /couldn't load the slack settings/i,
    );
    expect(screen.getByRole("button", { name: /save slack settings/i })).toBeDisabled();
  });

  it("sends the slack token only when the user typed one", async () => {
    // The field can never render a stored token, so a blank box must not be a
    // silent delete — the same three-way rule as the SMTP password. Saving the
    // default channel alone would otherwise disable every Slack delivery in
    // the workspace.
    slackMock.mockReturnValue({
      data: { has_token: true, default_channel: "#ops", updated_at: "2026-08-11T09:00:00Z" },
      isLoading: false,
      isError: false,
    });
    const user = userEvent.setup();
    renderPage();

    await user.click(screen.getByRole("button", { name: /save slack settings/i }));
    await waitFor(() => expect(slackSave).toHaveBeenCalled());
    expect(slackSave.mock.calls[0][0]).toEqual({ default_channel: "#ops" });
    expect(slackSave.mock.calls[0][0].token).toBeUndefined();

    await user.type(screen.getByLabelText(/bot token/i), "xoxb-new");
    await user.click(screen.getByRole("button", { name: /save slack settings/i }));
    await waitFor(() => expect(slackSave).toHaveBeenCalledTimes(2));
    expect(slackSave.mock.calls[1][0]).toEqual({
      token: "xoxb-new",
      default_channel: "#ops",
    });
  });

  it("says whether a slack token is stored, without rendering it", () => {
    // `has_token` is the only thing the server reports — there is no token
    // field on the DTO at all — so the page must say "stored" from that alone.
    slackMock.mockReturnValue({
      data: { has_token: true, default_channel: null, updated_at: "2026-08-11T09:00:00Z" },
      isLoading: false,
      isError: false,
    });
    renderPage();

    const field = screen.getByLabelText(/bot token/i) as HTMLInputElement;
    expect(field.value).toBe("");
    expect(field.placeholder).toMatch(/unchanged/i);
    expect(screen.getByText(/a token is stored/i)).toBeInTheDocument();
  });

  it("offers no remove until a slack app exists", () => {
    renderPage();
    expect(screen.queryByRole("button", { name: /remove slack app/i })).not.toBeInTheDocument();
  });

  // KI-012: the page follows the other settings tabs. Its title is the same
  // plain level-2 heading as General or Roles (no icon beside it), and
  // Encryption is the shared picker, not the browser's own select.
  it("titles the tab like the other settings tabs, with no icon in the heading", () => {
    renderPage();
    const heading = screen.getByRole("heading", { level: 2, name: "Notifications" });
    expect(heading.querySelector("svg")).toBeNull();
  });

  it("picks Encryption with the shared select and saves the choice", async () => {
    const user = userEvent.setup();
    renderPage();
    const encryption = screen.getByRole("combobox", { name: "Encryption" });
    expect(encryption.tagName).toBe("BUTTON");
    expect(encryption).toHaveTextContent("STARTTLS (usually port 587)");
    await user.click(encryption);
    await user.click(await screen.findByRole("option", { name: "TLS (usually port 465)" }));
    await user.click(screen.getByRole("button", { name: /^save$/i }));

    await waitFor(() => expect(saveMutate).toHaveBeenCalled());
    expect(saveMutate.mock.calls[0][0].tls_mode).toBe("implicit");
  });
});
