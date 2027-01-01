// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppLayout } from "../src/components/layout/AppLayout";
import { desktop, type Configuration } from "../src/lib/desktop";

const stata = {
  path: "/Applications/StataNow/StataMP.app",
  name: "Stata/MP 19.5",
  usable: true,
};
const empty: Configuration = {
  stataPath: null,
  configPath: "/tmp/example/config.toml",
  installation: null,
  overridePath: null,
};
const chosen = { ...empty, stataPath: stata.path, installation: stata };
vi.mock("../src/lib/desktop", () => ({
  desktop: {
    configuration: vi.fn(),
    discover: vi.fn(),
    select: vi.fn(),
  },
}));
beforeEach(() => {
  vi.mocked(desktop.configuration).mockResolvedValue(empty);
  vi.mocked(desktop.discover).mockResolvedValue([stata]);
});
afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.restoreAllMocks();
  vi.resetAllMocks();
});
function nav(name: string) {
  return within(screen.getByRole("navigation")).getByRole("button", { name });
}
async function settings() {
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Settings"));
  await screen.findByRole("heading", { name: "General" });
  return user;
}
it("changes language across views and persists it after reopening", async () => {
  const user = await settings();
  await user.click(screen.getByRole("combobox", { name: "Language" }));
  await user.click(await screen.findByRole("option", { name: "简体中文" }));
  expect(screen.getByRole("heading", { name: "通用" })).toBeTruthy();
  expect(nav("设置").getAttribute("aria-current")).toBe("page");
  expect(document.documentElement.lang).toBe("zh-CN");
  cleanup();
  render(<AppLayout />);
  await user.click(nav("设置"));
  expect(await screen.findByText("自动检测")).toBeTruthy();
});
it("opens Discovery from Change and reads back the saved TOML selection", async () => {
  vi.mocked(desktop.select).mockImplementation(async () => {
    vi.mocked(desktop.configuration).mockResolvedValue(chosen);
    return chosen;
  });
  const user = await settings();
  expect(screen.getByText("Auto-detect")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Change" }));
  expect(nav("Discovery").getAttribute("aria-current")).toBe("page");
  await user.click(await screen.findByRole("button", { name: "Use" }));
  expect(desktop.select).toHaveBeenCalledWith(stata.path);
  expect(await screen.findByText("Stata/MP 19.5")).toBeTruthy();
  expect(screen.getByTitle(stata.path).textContent).toBe(stata.path);
  expect(nav("Settings").getAttribute("aria-current")).toBe("page");
});
it("keeps Discovery open after rejecting an invalid path", async () => {
  vi.mocked(desktop.select).mockRejectedValue("invalidStata");
  const user = await settings();
  await user.click(screen.getByRole("button", { name: "Change" }));
  await user.type(screen.getByRole("textbox"), "/bad/app");
  await user.click(screen.getByRole("button", { name: "Use path" }));
  expect((await screen.findByRole("alert")).textContent).toContain(
    "valid Stata",
  );
  await user.click(screen.getByRole("button", { name: "Back to Settings" }));
  expect(await screen.findByText("Auto-detect")).toBeTruthy();
});
it("reports unreadable configuration and retries without writing", async () => {
  vi.mocked(desktop.configuration).mockRejectedValueOnce("readConfig");
  const user = await settings();
  expect((await screen.findByRole("alert")).textContent).toContain(
    "config.toml",
  );
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("Auto-detect")).toBeTruthy();
  expect(desktop.select).not.toHaveBeenCalled();
});
it("allows returning to automatic detection and preserves an environment override", async () => {
  const overridePath = "/opt/alternate/StataMP.app";
  vi.mocked(desktop.configuration).mockResolvedValue({
    ...chosen,
    overridePath,
  });
  vi.mocked(desktop.select).mockImplementation(async () => {
    vi.mocked(desktop.configuration).mockResolvedValue({
      ...empty,
      overridePath,
    });
    return { ...empty, overridePath };
  });
  const user = await settings();
  expect(screen.getByTitle(overridePath).textContent).toBe(overridePath);
  await user.click(screen.getByRole("button", { name: "Change" }));
  await screen.findByText(stata.name);
  await user.click(screen.getByRole("button", { name: "Use" }));
  expect(desktop.select).toHaveBeenCalledWith(null);
  await screen.findByRole("heading", { name: "Configure" });
  expect(screen.getByText("Auto-detect")).toBeTruthy();
  expect(screen.getByTitle(overridePath).textContent).toBe(overridePath);
});

it("uses the system language by default and follows changes", async () => {
  const language = vi
    .spyOn(navigator, "language", "get")
    .mockReturnValue("zh-CN");
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("设置"));
  expect(screen.getByRole("heading", { name: "通用" })).toBeTruthy();
  language.mockReturnValue("en-US");
  window.dispatchEvent(new Event("languagechange"));
  expect(await screen.findByRole("heading", { name: "General" })).toBeTruthy();
  expect(nav("Settings").getAttribute("aria-current")).toBe("page");
});
