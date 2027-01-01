// @vitest-environment jsdom
import { StrictMode } from "react";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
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
    check: vi.fn(),
    coreVersion: vi.fn(),
    externalInstalls: vi.fn(),
    updateExternal: vi.fn(),
    install: vi.fn(),
    releases: vi.fn(),
  },
}));
beforeEach(() => {
  vi.mocked(desktop.coreVersion).mockResolvedValue("1.0.0");
  vi.mocked(desktop.externalInstalls).mockResolvedValue([]);
  vi.mocked(desktop.configuration).mockResolvedValue(empty);
  vi.mocked(desktop.discover).mockResolvedValue([stata]);
  vi.mocked(desktop.check).mockResolvedValue({ status: "notPublished" });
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
function disableStartupChecks() {
  localStorage.setItem(
    "stata-bridge.desktop.preferences",
    JSON.stringify({ autoCheck: false }),
  );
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
  expect(screen.getByRole("switch").getAttribute("aria-checked")).toBe("true");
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
it("checks both components by default and remembers an explicit opt-out", async () => {
  vi.mocked(desktop.check).mockImplementation(async (component) => ({
    status: "available",
    version: component === "desktop" ? "0.2.0" : "1.1.0",
  }));
  const user = userEvent.setup();
  render(
    <StrictMode>
      <AppLayout />
    </StrictMode>,
  );
  await user.click(await screen.findByRole("button", { name: "View update" }));
  expect(desktop.check).toHaveBeenCalledTimes(2);
  expect(desktop.check).toHaveBeenCalledWith("desktop");
  expect(desktop.check).toHaveBeenCalledWith("core");
  expect(screen.getAllByRole("status").map((el) => el.textContent)).toEqual([
    "Desktop update available",
    "Core update available",
  ]);
  expect(desktop.install).not.toHaveBeenCalled();
  expect(desktop.releases).not.toHaveBeenCalled();
  await user.click(nav("Settings"));
  expect(screen.getByRole("switch").getAttribute("aria-checked")).toBe("true");
  await user.click(screen.getByRole("switch"));
  cleanup();
  render(<AppLayout />);
  expect(desktop.check).toHaveBeenCalledTimes(2);
});
it("defaults to checking when old preferences only contain a language", async () => {
  localStorage.setItem(
    "stata-bridge.desktop.preferences",
    JSON.stringify({ language: "en" }),
  );
  await settings();
  expect(desktop.check).toHaveBeenCalledTimes(2);
  expect(screen.getByRole("switch").getAttribute("aria-checked")).toBe("true");
});
it("allows manual checks and recovers from a network error", async () => {
  disableStartupChecks();
  vi.mocked(desktop.check).mockRejectedValueOnce("updateCheck");
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Updates"));
  await user.click(
    within(
      screen.getByRole("region", { name: "Stata Bridge Desktop" }),
    ).getByRole("button", { name: "Check for updates" }),
  );
  await waitFor(() =>
    expect(screen.getByRole("status").textContent).toContain("Could not"),
  );
  await user.click(
    within(
      screen.getByRole("region", { name: "Stata Bridge Desktop" }),
    ).getByRole("button", { name: "Check for updates" }),
  );
  expect(screen.getByRole("status").textContent).toContain(
    "No Desktop release",
  );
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

it("installs the selected component only after an explicit click", async () => {
  disableStartupChecks();
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Updates"));
  expect(desktop.check).not.toHaveBeenCalled();
  for (const component of ["core", "desktop"] as const) {
    const isCore = component === "core";
    const version = isCore ? "1.1.0" : "0.2.0";
    const card = within(
      screen.getByRole("region", {
        name: isCore ? "Stata Bridge Core" : "Stata Bridge Desktop",
      }),
    );
    vi.mocked(desktop.check).mockResolvedValueOnce({
      status: "available",
      version,
    });
    await user.click(card.getByRole("button", { name: "Check for updates" }));
    expect(desktop.check).toHaveBeenLastCalledWith(component);
    expect(card.getByText("→ v" + version)).toBeTruthy();
    expect(desktop.install).not.toHaveBeenCalledWith(component, version);
    if (isCore) vi.mocked(desktop.coreVersion).mockResolvedValue(version);
    await user.click(
      card.getByRole("button", { name: "Download and install" }),
    );
    expect(desktop.install).toHaveBeenLastCalledWith(component, version);
    expect(card.getByRole("status").textContent).toContain(
      isCore ? "New sessions" : "Restart Desktop",
    );
  }
});

it("keeps the other component usable after a changed release and failed download", async () => {
  disableStartupChecks();
  vi.mocked(desktop.check).mockResolvedValue({
    status: "available",
    version: "1.1.0",
  });
  vi.mocked(desktop.install)
    .mockRejectedValueOnce("releaseChanged")
    .mockRejectedValueOnce("installError");
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Updates"));
  const card = within(
    screen.getByRole("region", { name: "Stata Bridge Core" }),
  );
  for (const expected of ["release has changed", "Installation failed"]) {
    await user.click(card.getByRole("button", { name: "Check for updates" }));
    await user.click(
      card.getByRole("button", { name: "Download and install" }),
    );
    expect(card.getByRole("status").textContent).toContain(expected);
    expect(card.getByText("v1.0.0")).toBeTruthy();
  }
  expect(
    within(screen.getByRole("region", { name: "Stata Bridge Desktop" }))
      .getByRole("button")
      .hasAttribute("disabled"),
  ).toBe(false);
});

it("preserves a running install across navigation and blocks competing installs", async () => {
  disableStartupChecks();
  const user = userEvent.setup();
  let finish!: () => void;
  vi.mocked(desktop.install).mockImplementation(
    () =>
      new Promise<void>((resolve) => {
        finish = resolve;
      }),
  );
  vi.mocked(desktop.check).mockResolvedValue({
    status: "available",
    version: "1.1.0",
  });
  render(<AppLayout />);
  await user.click(nav("Updates"));
  for (const check of screen.getAllByRole("button", {
    name: "Check for updates",
  })) {
    await user.click(check);
  }
  await user.click(
    screen.getAllByRole("button", { name: "Download and install" })[1],
  );
  await user.click(nav("Settings"));
  await user.click(nav("Updates"));
  const appButton = screen.getByRole("button", {
    name: "Download and install",
  });
  expect(appButton.hasAttribute("disabled")).toBe(true);
  expect(desktop.install).toHaveBeenCalledTimes(1);
  vi.mocked(desktop.coreVersion).mockResolvedValue("1.1.0");
  finish();
  await screen.findByText(/New sessions/);
  expect(appButton.hasAttribute("disabled")).toBe(false);
});

const localCLI = {
  method: "local" as const,
  path: "/Users/demo/.cargo/bin/stata-cli",
  version: "0.1.0",
  source: "/Users/demo/Code/stata bridge",
};
it("only updates the separate CLI after manual confirmation", async () => {
  vi.mocked(desktop.externalInstalls).mockResolvedValue([localCLI]);
  vi.mocked(desktop.updateExternal).mockResolvedValue([
    { ...localCLI, version: "1.0.1" },
  ]);
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Updates"));
  expect(screen.getByTitle(localCLI.path)).toBeTruthy();
  expect(desktop.check).toHaveBeenCalledTimes(2);
  expect(desktop.updateExternal).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Update manually" }));
  expect(screen.getByTitle(localCLI.source)).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  expect(desktop.updateExternal).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Update manually" }));
  await user.click(screen.getByRole("button", { name: "Confirm update" }));
  expect(desktop.updateExternal).toHaveBeenCalledExactlyOnceWith(localCLI);
  expect(desktop.install).not.toHaveBeenCalled();
  expect(screen.getByText("v1.0.1")).toBeTruthy();
  expect(screen.getByText("v1.0.0")).toBeTruthy();
});
it("shows no separate section without a CLI and does not run an unknown installer", async () => {
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Updates"));
  expect(screen.queryByText("Separate CLI installations")).toBeNull();
  vi.mocked(desktop.externalInstalls).mockResolvedValue([
    { ...localCLI, method: "unknown", source: null },
  ]);
  await user.click(nav("Home"));
  await user.click(nav("Updates"));
  expect(await screen.findByText("Separate CLI installations")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Update manually" })).toBeNull();
  expect(desktop.updateExternal).not.toHaveBeenCalled();
});
