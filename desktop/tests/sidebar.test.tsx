// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { AppLayout } from "../src/components/layout/AppLayout";

afterEach(() => {
  vi.restoreAllMocks();
  cleanup();
  localStorage.clear();
});

function button(name: string) {
  return screen.getByRole("button", { name });
}

it("shows one view per destination and keeps the selected page when collapsed", async () => {
  const user = userEvent.setup();
  render(<AppLayout />);
  const nav = screen.getByRole("navigation");
  expect(within(nav).getAllByRole("button")).toHaveLength(6);
  expect(button("Home").getAttribute("aria-current")).toBe("page");
  for (const name of ["Discovery", "Agents", "Updates", "Settings", "Home"]) {
    await user.click(button(name));
    expect(screen.getByRole("main", { name }).dataset.view).toBe(
      name.toLowerCase(),
    );
    expect(within(nav).getAllByRole("button", { current: "page" })).toEqual([
      button(name),
    ]);
  }
  await user.click(button("Discovery"));
  await user.click(button("Collapse sidebar"));
  expect(screen.getByRole("complementary").dataset.state).toBe("collapsed");
  expect(button("Expand sidebar").getAttribute("aria-expanded")).toBe("false");
  expect(button("Discovery").getAttribute("aria-current")).toBe("page");
  await user.click(button("Agents"));
  await user.click(button("Expand sidebar"));
  expect(screen.getByRole("main").dataset.view).toBe("agents");
  expect(screen.getByRole("complementary").dataset.state).toBe("expanded");
});

it("remembers the shortcut toggle and ignores repeated or editing keystrokes", () => {
  const first = render(<AppLayout />);
  fireEvent.keyDown(window, { key: "b", metaKey: true });
  expect(button("Expand sidebar")).toBeTruthy();
  first.unmount();
  render(
    <>
      <AppLayout />
      <input aria-label="Editor" />
    </>,
  );
  fireEvent.keyDown(window, { key: "b", metaKey: true, repeat: true });
  fireEvent.keyDown(screen.getByRole("textbox"), { key: "b", ctrlKey: true });
  expect(button("Expand sidebar")).toBeTruthy();
  fireEvent.keyDown(window, { key: "b", ctrlKey: true });
  expect(button("Collapse sidebar")).toBeTruthy();
});

it("only shows navigation tooltips in icon mode and supports keyboard activation", async () => {
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.hover(button("Home"));
  expect(screen.queryByRole("tooltip")).toBeNull();
  await user.click(button("Collapse sidebar"));
  await user.hover(button("Settings"));
  expect((await screen.findByRole("tooltip")).textContent).toBe("Settings");
  await user.unhover(button("Settings"));
  button("Updates").focus();
  await user.keyboard("{Enter}");
  expect(screen.getByRole("main").dataset.view).toBe("updates");
});

it("keeps the toggle in the content header and follows the active group", async () => {
  const user = userEvent.setup();
  render(<AppLayout />);
  const header = screen.getByRole("banner");
  const sidebar = screen.getByRole("complementary");
  const trigger = button("Collapse sidebar");
  expect(header.contains(trigger)).toBe(true);
  expect(sidebar.contains(trigger)).toBe(false);
  expect(trigger.getAttribute("data-tauri-drag-region")).toBe("false");
  expect(trigger.getAttribute("aria-controls")).toBe(sidebar.id);
  expect(within(header).getByText("Workspace")).toBeTruthy();
  expect(within(header).getByText("Home")).toBeTruthy();
  await user.click(trigger);
  await user.click(button("Settings"));
  expect(within(header).getByText("System")).toBeTruthy();
  expect(within(header).getByText("Settings")).toBeTruthy();
  expect(
    within(header).getByRole("button", { name: "Expand sidebar" }),
  ).toBeTruthy();
  expect(screen.getByRole("main").dataset.view).toBe("settings");
});

it.each(["MacIntel", "Linux x86_64"])(
  "reserves space above the brand only in the macOS sidebar on %s",
  async (platform) => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
    const user = userEvent.setup();
    const { container } = render(<AppLayout />);
    const brand = container.querySelector('[data-slot="sidebar-header"]')!;
    const header = screen.getByRole("banner");
    expect(brand.getAttribute("data-tauri-drag-region")).toBe("deep");
    expect(header.getAttribute("data-tauri-drag-region")).toBe("deep");
    expect(
      container.querySelector('[data-tauri-drag-region="true"]'),
    ).toBeNull();
    expect(brand.classList.contains("h-titlebar")).toBe(true);
    expect(header.classList.contains("h-titlebar")).toBe(true);
    const controls = container.querySelector(
      '[data-slot="window-controls-space"]',
    );
    expect(!!controls).toBe(platform === "MacIntel");
    if (controls) {
      expect(controls.nextElementSibling).toBe(brand);
      expect(controls.parentElement).toBe(screen.getByRole("complementary"));
      expect(controls.getAttribute("data-tauri-drag-region")).toBe("deep");
    }
    const logo = brand.querySelector("img");
    expect(logo).not.toBeNull();
    await user.click(button("Collapse sidebar"));
    expect(brand.querySelector("img")).toBe(logo);
    expect(brand.textContent).toBe("");
    await user.click(button("Expand sidebar"));
    expect(within(brand as HTMLElement).getByText("Stata Bridge")).toBeTruthy();
  },
);

it("enlarges both navigation groups in icon mode without resizing the toolbar", async () => {
  const user = userEvent.setup();
  render(<AppLayout />);
  const nav = screen.getByRole("navigation");
  const trigger = button("Collapse sidebar");
  const toolbarClass = trigger.className;
  const items = within(nav).getAllByRole("button");
  const expandedClasses = items.map((item) => item.className);
  await user.click(trigger);
  expect(button("Expand sidebar").className).toBe(toolbarClass);
  for (const item of items) {
    expect(item.classList.contains("h-12")).toBe(true);
    expect(item.classList.contains("[&_svg]:size-sidebar-icon-collapsed")).toBe(
      true,
    );
    expect(item.classList.contains("[&_svg]:size-sidebar-icon")).toBe(false);
  }
  await user.click(button("Expand sidebar"));
  expect(items.map((item) => item.className)).toEqual(expandedClasses);
});

it("tracks the divider, remembers its width and resets on double-click", async () => {
  const user = userEvent.setup();
  const first = render(<AppLayout />);
  const grip = screen.getByRole("separator", { name: "Resize sidebar" });
  const sidebar = screen.getByRole("complementary");
  const pointer = { pointerId: 7, isPrimary: true, button: 0 };
  const capture = vi.fn();
  Object.defineProperty(grip, "setPointerCapture", { value: capture });
  expect(sidebar.style.width).toBe("256px");
  fireEvent.pointerDown(grip, { ...pointer, clientX: 259 });
  expect(capture).toHaveBeenCalledWith(7);
  fireEvent.pointerMove(grip, { ...pointer, clientX: 323 });
  expect(sidebar.style.width).toBe("320px");
  fireEvent.pointerUp(grip, { ...pointer, clientX: 339 });
  expect(sidebar.style.width).toBe("336px");
  await user.click(button("Collapse sidebar"));
  expect(screen.queryByRole("separator")).toBeNull();
  await user.click(button("Expand sidebar"));
  expect(sidebar.style.width).toBe("336px");
  first.unmount();
  render(<AppLayout />);
  const restored = screen.getByRole("separator");
  expect(restored.getAttribute("aria-valuenow")).toBe("336");
  fireEvent.doubleClick(restored);
  expect(restored.getAttribute("aria-valuenow")).toBe("256");
});

it("respects width limits and restores the preferred width when the window grows", () => {
  const windowWidth = vi
    .spyOn(window, "innerWidth", "get")
    .mockReturnValue(1000);
  render(<AppLayout />);
  const grip = screen.getByRole("separator");
  const width = () => grip.getAttribute("aria-valuenow");
  fireEvent.keyDown(grip, { key: "Home" });
  fireEvent.keyDown(grip, { key: "ArrowLeft" });
  expect(width()).toBe("192");
  fireEvent.keyDown(grip, { key: "ArrowRight" });
  expect(width()).toBe("200");
  fireEvent.keyDown(grip, { key: "End" });
  expect(width()).toBe("400");
  windowWidth.mockReturnValue(800);
  fireEvent.resize(window);
  expect(width()).toBe("288");
  windowWidth.mockReturnValue(1000);
  fireEvent.resize(window);
  expect(width()).toBe("400");
});
