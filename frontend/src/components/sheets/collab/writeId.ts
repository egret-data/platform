/** A random UUID (the client id and the write ids). */
export function newUuid(): string {
  return typeof crypto !== "undefined" && typeof crypto.randomUUID === "function" ? crypto.randomUUID() : `c-${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`;
}

const ids = new WeakMap<object, Map<number, string>>();

/** The id of one logical write: the same for the same owner object and slot until `settleWrite`, so a retry repeats it. */
export function writeIdFor(owner: object, slot = 0): string {
  let slots = ids.get(owner);
  if (slots === undefined) {
    slots = new Map();
    ids.set(owner, slots);
  }
  let id = slots.get(slot);
  if (id === undefined) {
    id = newUuid();
    slots.set(slot, id);
  }
  return id;
}

export function settleWrite(owner: object): void {
  ids.delete(owner);
}
