import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";

import { ConfigTable } from "@/components/config/ConfigTable";
import { DestinationRows } from "@/components/alerts/DestinationRows";
import { emptyDestination, type Destination } from "@/components/alerts/destinations";

describe("DestinationRows", () => {
  it("tells the user private hosts are refused and links the notifications docs (KI-035)", () => {
    const webhook: Destination = {
      ...emptyDestination("webhook"),
      url: "https://hooks.example.com/egret",
    } as Destination;
    render(
      <ConfigTable>
        <DestinationRows value={[webhook]} onChange={() => {}} />
      </ConfigTable>,
    );

    expect(screen.getByText(/private, loopback and link-local hosts are refused/i)).toBeInTheDocument();
    expect(screen.getByText(/automation\.webhook_allow_hosts/)).toBeInTheDocument();
    const link = screen.getByRole("link", { name: /notifications docs/i });
    expect(link).toHaveAttribute(
      "href",
      "https://egret-data.github.io/docs/platform/explore/alerts-and-reports/notifications#webhook",
    );
  });

  it("does not show the webhook hint on an email destination", () => {
    const email: Destination = emptyDestination("email");
    render(
      <ConfigTable>
        <DestinationRows value={[email]} onChange={() => {}} />
      </ConfigTable>,
    );

    expect(screen.queryByText(/webhook_allow_hosts/)).not.toBeInTheDocument();
  });
});
