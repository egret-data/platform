import { screen } from "@testing-library/react";
import type userEvent from "@testing-library/user-event";

type User = ReturnType<typeof userEvent.setup>;

/** Opens a menu-bar menu (File, Edit, Insert, Data …) and clicks one of its items. */
export async function menuItem(u: User, menu: string, name: string | RegExp) {
  await u.click(screen.getByRole("menuitem", { name: menu }));
  await u.click(await screen.findByRole("menuitem", { name }));
}

/** Opens the Columns panel unless it is already open (the menu item toggles it). */
export async function openColumnsPanel(u: User) {
  if (screen.queryByRole("complementary", { name: "Columns" }) === null) await menuItem(u, "Data", "Columns…");
}
