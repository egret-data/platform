import { describe, expect, it } from "vitest";

import { PresenceStore } from "./presenceStore";

const at = (user: string) => ({ client: "tab-1", user: { id: user, name: user }, color: 1, tab: "s1", sel: null, object: null, editing: false, left: false });

describe("presence under my tab's client id", () => {
  it("is my own echo only when the person is me", () => {
    const store = new PresenceStore({ ownClient: "tab-1", ownUserId: "me" });
    store.setEnabled(true);
    store.apply(at("me"));
    expect(store.entries()).toHaveLength(0);
    store.apply(at("lan"));
    expect(store.entries()).toHaveLength(1);
    store.apply({ ...at("lan"), user: null, color: null, tab: null, left: true });
    expect(store.entries()).toHaveLength(0);
    store.dispose();
  });
});
