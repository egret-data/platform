import type { UserEvent } from "@testing-library/user-event";

/**
 * Put `text` in a field with one paste instead of one keystroke each.
 *
 * `user.type` costs a full re-render per character, about 55 ms each on the big forms
 * (EngineRegister, the catalog and StarRocks forms), so a few typed fields run past the
 * 5 s test timeout as soon as the machine is busy. Use it where the test is about what the
 * form does with the value; keep `user.type` where the keystrokes themselves are the point.
 */
export async function fill(user: UserEvent, el: HTMLElement, text: string) {
  await user.click(el);
  await user.paste(text);
}
