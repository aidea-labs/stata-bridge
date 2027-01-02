// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppLayout } from "../src/components/layout/AppLayout";
import { desktop, type AgentPreview } from "../src/lib/desktop";

vi.mock("../src/lib/desktop", () => ({
  desktop: {
    activeStata: vi.fn(),
    previewAgent: vi.fn(),
    homeAction: vi.fn(),
    coreVersion: vi.fn(),
    externalInstalls: vi.fn(),
    discover: vi.fn(),
    configuration: vi.fn(),
    agentCommand: vi.fn(),
  },
}));
const found = {
  path: "/Applications/Stata Now/StataMP.app",
  name: "Stata/MP 19.5",
  usable: true,
};
const empty: AgentPreview = {
  name: "stata-mcp",
  path: "/tmp/test",
  configured: false,
  revision: "a",
  before: null,
  after: "new",
  diff: "+new",
  cli: null,
};

beforeEach(() => {
  localStorage.setItem(
    "stata-bridge.desktop.preferences",
    JSON.stringify({ autoCheck: false, language: "en" }),
  );
  vi.mocked(desktop.coreVersion).mockResolvedValue("1.0.0");
  vi.mocked(desktop.activeStata).mockResolvedValue(found);
  vi.mocked(desktop.externalInstalls).mockResolvedValue([]);
  vi.mocked(desktop.previewAgent).mockResolvedValue(empty);
  vi.mocked(desktop.homeAction).mockResolvedValue();
  vi.mocked(desktop.agentCommand).mockResolvedValue("/demo/current/stata-mcp");
  vi.mocked(desktop.discover).mockResolvedValue([found]);
  vi.mocked(desktop.configuration).mockResolvedValue({
    configPath: "/tmp/test",
    stataPath: null,
    installation: null,
    overridePath: null,
  });
});
afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.resetAllMocks();
});

it("shows the effective installation and distinguishes configured, missing and other agent entries", async () => {
  vi.mocked(desktop.previewAgent).mockImplementation(async (agent) => ({
    ...empty,
    configured: agent === "codex",
    before: agent === "deepseek" ? "old" : null,
  }));
  render(<AppLayout />);
  expect(await screen.findByText(found.name)).toBeTruthy();
  expect(screen.getByTitle(found.path)).toBeTruthy();
  expect(screen.getByText("Available")).toBeTruthy();
  expect(screen.getByText("Core v1.0.0")).toBeTruthy();
  expect(screen.getByText(/Desktop v/)).toBeTruthy();
  for (const [client, status] of [
    ["OpenAI Codex", "Configured"],
    ["Claude Code", "Not configured"],
    ["DeepSeek Harness", "Different configuration"],
    ["Cursor", "Not configured"],
  ]) {
    expect(screen.getByText(client).closest("li")?.textContent).toContain(
      status,
    );
  }
  expect(screen.queryByText("WorkBuddy")).toBeNull();
  expect(desktop.previewAgent).not.toHaveBeenCalledWith("workbuddy");
  expect(desktop.homeAction).not.toHaveBeenCalled();
  await userEvent.click(screen.getByRole("button", { name: "Manage agents" }));
  expect(screen.getByRole("main", { name: "Agents" })).toBeTruthy();
});
it("includes WorkBuddy on Home when following a Chinese system language", async () => {
  const language = vi
    .spyOn(navigator, "language", "get")
    .mockReturnValue("zh-CN");
  try {
    localStorage.setItem(
      "stata-bridge.desktop.preferences",
      JSON.stringify({ autoCheck: false, language: "system" }),
    );
    vi.mocked(desktop.previewAgent).mockImplementation(async (agent) => ({
      ...empty,
      configured: agent === "workbuddy",
    }));
    render(<AppLayout />);
    expect(await screen.findByText("已配置")).toBeTruthy();
    expect(screen.getByText("WorkBuddy").closest("li")?.textContent).toContain(
      "已配置",
    );
    expect(screen.getByText("Cursor")).toBeTruthy();
  } finally {
    language.mockRestore();
  }
});
it("routes users to Discovery if there is no usable Stata", async () => {
  vi.mocked(desktop.activeStata).mockResolvedValue(null);
  render(<AppLayout />);
  expect(await screen.findByText("Stata not found")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Open Stata CLI" })).toBeNull();
  expect(screen.getByRole("button", { name: "Connect an agent" })).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Find Stata" }));
  expect(screen.getByRole("main", { name: "Discovery" })).toBeTruthy();
});
it("refreshes detection without opening Stata and keeps read errors distinct", async () => {
  vi.mocked(desktop.activeStata).mockRejectedValueOnce("readConfig");
  vi.mocked(desktop.previewAgent).mockRejectedValueOnce("agentRead");
  render(<AppLayout />);
  expect(await screen.findByText(/Could not read config.toml/)).toBeTruthy();
  expect(screen.getByText("Unable to verify")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Refresh status" }));
  expect(await screen.findByText(found.name)).toBeTruthy();
  expect(desktop.homeAction).not.toHaveBeenCalled();
});
it("opens only the requested shortcut and keeps GitHub available in icon mode", async () => {
  const user = userEvent.setup();
  render(<AppLayout />);
  const main = within(screen.getByRole("main"));
  await main.findByText("Available");
  for (const [label, action] of [
    ["Open Stata CLI", "terminal"],
    ["Config folder", "configFolder"],
    ["Documentation", "documentation"],
    ["GitHub", "github"],
  ]) {
    await user.click(main.getByRole("button", { name: label }));
    expect(desktop.homeAction).toHaveBeenLastCalledWith(action);
  }
  await user.click(screen.getByRole("button", { name: "Collapse sidebar" }));
  const sidebar = within(screen.getByRole("navigation"));
  await user.click(sidebar.getByRole("button", { name: "GitHub" }));
  expect(desktop.homeAction).toHaveBeenCalledTimes(5);
  expect(desktop.homeAction).toHaveBeenLastCalledWith("github");
  expect(
    sidebar.getByRole("button", { name: "Home", current: "page" }),
  ).toBeTruthy();
});
it("shows and dismisses terminal errors", async () => {
  vi.mocked(desktop.homeAction).mockRejectedValueOnce("openTerminalError");
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(
    await screen.findByRole("button", { name: "Open Stata CLI" }),
  );
  expect(screen.getByRole("alert").textContent).toContain(
    "Could not open the terminal",
  );
  await user.click(screen.getByRole("button", { name: "Dismiss error" }));
  expect(screen.queryByRole("alert")).toBeNull();
});
