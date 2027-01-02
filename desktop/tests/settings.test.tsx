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
    activeStata: vi.fn(),
    homeAction: vi.fn(),
    configuration: vi.fn(),
    discover: vi.fn(),
    select: vi.fn(),
    check: vi.fn(),
    coreVersion: vi.fn(),
    externalInstalls: vi.fn(),
    updateExternal: vi.fn(),
    agentCommand: vi.fn(),
    previewAgent: vi.fn(),
    applyAgent: vi.fn(),
    runAgent: vi.fn(),
    openAgentHelp: vi.fn(),
    install: vi.fn(),
    releases: vi.fn(),
  },
}));
beforeEach(() => {
  vi.mocked(desktop.activeStata).mockResolvedValue(stata);
  vi.mocked(desktop.coreVersion).mockResolvedValue("1.0.0");
  vi.mocked(desktop.externalInstalls).mockResolvedValue([]);
  vi.mocked(desktop.agentCommand).mockResolvedValue("/test/current/stata-mcp");
  vi.mocked(desktop.previewAgent).mockImplementation(async (agent) => ({
    path: "/test/" + agent,
    revision: "rev-" + agent,
    name: "stata-mcp",
    configured: false,
    before: agent === "deepseek" ? "old stata-cli" : null,
    after: "new " + agent + " configuration",
    cli:
      agent === "codex" || agent === "claude"
        ? agent + " mcp add stata-mcp -- /test/current/stata-mcp"
        : null,
    diff:
      agent === "codex" || agent === "claude"
        ? ""
        : "@@ -1 +1 @@\n-old stata-cli\n+new " + agent + " configuration\n",
  }));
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
  expect(await screen.findByText("Auto-detect")).toBeTruthy();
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
it("copies the stable built-in MCP path regardless of other CLI installations", async () => {
  const command =
    "/Users/demo/Library/Application Support/demo/core/target/current/stata-mcp";
  vi.mocked(desktop.externalInstalls).mockResolvedValue([localCLI]);
  vi.mocked(desktop.agentCommand).mockResolvedValue(command);
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Agents"));
  await user.click(await screen.findByRole("button", { name: "Copy prompt" }));
  const prompt = await navigator.clipboard.readText();
  expect(prompt).toContain(JSON.stringify(command));
  expect(prompt).toContain("stdio");
  expect(prompt).toContain("display 2 + 2");
  expect(prompt).not.toContain(localCLI.path);
  expect(desktop.updateExternal).not.toHaveBeenCalled();
});
it("never falls back to a system command if Core is missing", async () => {
  vi.mocked(desktop.externalInstalls).mockResolvedValue([localCLI]);
  vi.mocked(desktop.agentCommand).mockRejectedValue("coreMissing");
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Agents"));
  expect(
    await screen.findByText(/Could not load the bundled Core/),
  ).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Copy prompt" })).toBeNull();
});

async function agentPage(name: string) {
  const user = userEvent.setup();
  render(<AppLayout />);
  await user.click(nav("Agents"));
  const card = within(await screen.findByRole("region", { name }));
  return { user, card };
}
const done = {
  configured: true,
  name: "stata-mcp",
  before: null,
  after: "new config",
  revision: "next",
  path: "/test",
  diff: "",
  cli: null,
};
it("previews commands and a unified diff, then applies only the Harness patch", async () => {
  const { user, card } = await agentPage("DeepSeek Harness");
  expect(screen.getAllByRole("button", { name: "Run" })).toHaveLength(2);
  const toggle = card.getByRole("button", {
    name: "Launch settings",
    expanded: false,
  });
  const panel = document.getElementById(toggle.getAttribute("aria-controls")!)!;
  expect(panel.hidden).toBe(true);
  await user.click(toggle);
  expect(panel.hidden).toBe(false);
  expect(card.getByText("-old stata-cli")).toBeTruthy();
  expect(card.getByText("+new deepseek configuration")).toBeTruthy();
  await user.click(toggle);
  expect(panel.hidden).toBe(true);
  expect(desktop.applyAgent).not.toHaveBeenCalled();
  expect(desktop.runAgent).not.toHaveBeenCalled();
  vi.mocked(desktop.applyAgent).mockResolvedValue(done);
  await user.click(card.getByRole("button", { name: "Apply" }));
  expect(desktop.applyAgent).toHaveBeenCalledExactlyOnceWith(
    "deepseek",
    "rev-deepseek",
  );
  expect(card.getByText("Configured")).toBeTruthy();
  expect(desktop.runAgent).not.toHaveBeenCalled();
});
it("previews and applies Cursor without exposing WorkBuddy in English", async () => {
  const { user, card } = await agentPage("Cursor");
  expect(screen.queryByText("WorkBuddy")).toBeNull();
  expect(desktop.previewAgent).not.toHaveBeenCalledWith("workbuddy");
  expect(card.queryByRole("button", { name: "Run" })).toBeNull();
  await user.click(
    card.getByRole("button", { name: "Launch settings", expanded: false }),
  );
  expect(card.getByText("+new cursor configuration")).toBeTruthy();
  expect(desktop.applyAgent).not.toHaveBeenCalled();
  vi.mocked(desktop.applyAgent).mockResolvedValue(done);
  await user.click(card.getByRole("button", { name: "Apply" }));
  expect(desktop.applyAgent).toHaveBeenCalledExactlyOnceWith(
    "cursor",
    "rev-cursor",
  );
  expect(card.getByText("Configured")).toBeTruthy();
  expect(desktop.runAgent).not.toHaveBeenCalled();
});

it("adds WorkBuddy in Chinese, hides it again in English and leaves Cursor available", async () => {
  const user = await settings();
  await user.click(screen.getByRole("combobox", { name: "Language" }));
  await user.click(await screen.findByRole("option", { name: "简体中文" }));
  await user.click(nav("智能体"));
  const card = within(await screen.findByRole("region", { name: "WorkBuddy" }));
  expect(screen.getByRole("region", { name: "Cursor" })).toBeTruthy();
  await user.click(
    card.getByRole("button", { name: "启动配置差异", expanded: false }),
  );
  expect(card.getByText("+new workbuddy configuration")).toBeTruthy();
  vi.mocked(desktop.applyAgent).mockResolvedValue(done);
  await user.click(card.getByRole("button", { name: "应用" }));
  expect(desktop.applyAgent).toHaveBeenCalledExactlyOnceWith(
    "workbuddy",
    "rev-workbuddy",
  );
  expect(card.getByText("已配置")).toBeTruthy();
  expect(desktop.runAgent).not.toHaveBeenCalled();
  await user.click(nav("设置"));
  await user.click(screen.getByRole("combobox", { name: "语言" }));
  await user.click(await screen.findByRole("option", { name: "English" }));
  vi.mocked(desktop.previewAgent).mockClear();
  await user.click(nav("Agents"));
  expect(await screen.findByRole("region", { name: "Cursor" })).toBeTruthy();
  expect(screen.queryByText("WorkBuddy")).toBeNull();
  expect(desktop.previewAgent).not.toHaveBeenCalledWith("workbuddy");
});

it("blocks a stale preview and requires a fresh check", async () => {
  vi.mocked(desktop.applyAgent).mockRejectedValue("agentChanged");
  const { user, card } = await agentPage("DeepSeek Harness");
  await user.click(card.getByRole("button", { name: "Apply" }));
  expect(card.queryByRole("button", { name: "Apply" })).toBeNull();
  expect(card.getByRole("alert").textContent).toContain(
    "configuration changed",
  );
  await user.click(card.getByRole("button", { name: "Refresh preview" }));
  await user.click(
    await card.findByRole("button", {
      name: "Launch settings",
      expanded: false,
    }),
  );
  expect(await card.findByText("+new deepseek configuration")).toBeTruthy();
  expect(desktop.applyAgent).toHaveBeenCalledTimes(1);
});
it.each([
  ["OpenAI Codex", "codex"],
  ["Claude Code", "claude"],
])("streams %s output and verifies the result", async (name, id) => {
  let finish!: () => void;
  vi.mocked(desktop.runAgent).mockImplementation(async (_a, _r, log) => {
    log("Writing config…");
    await new Promise<void>((resolve) => {
      finish = resolve;
    });
    return { exitCode: 0, preview: done };
  });
  const { user, card } = await agentPage(name);
  await user.click(card.getByRole("button", { name: "Copy command" }));
  expect(await navigator.clipboard.readText()).toContain(id + " mcp add");
  expect(desktop.runAgent).not.toHaveBeenCalled();
  await user.click(card.getByRole("button", { name: "Run" }));
  expect(desktop.runAgent).toHaveBeenCalledExactlyOnceWith(
    id,
    "rev-" + id,
    expect.any(Function),
  );
  expect(card.getByRole("log").textContent).toContain("Writing config");
  expect(
    card.getByRole("button", { name: "Running…" }).hasAttribute("disabled"),
  ).toBe(true);
  finish();
  expect(await card.findByText("Configured")).toBeTruthy();
  expect(card.getByText("exit 0")).toBeTruthy();
  expect(desktop.applyAgent).not.toHaveBeenCalled();
});
it("previews troubleshooting without sharing raw output and only opens Terminal on confirmation", async () => {
  vi.mocked(desktop.runAgent).mockImplementation(async (_a, _r, log) => {
    log("MCP server already exists: private diagnostic detail");
    return { exitCode: 7, preview: null };
  });
  vi.mocked(desktop.openAgentHelp).mockResolvedValue();
  const { user, card } = await agentPage("Claude Code");
  await user.click(card.getByRole("button", { name: "Run" }));
  expect(card.getByRole("button", { name: "Retry" })).toBeTruthy();
  await user.click(card.getByRole("button", { name: "Ask Claude Code" }));
  expect(desktop.openAgentHelp).not.toHaveBeenCalled();
  const prompt = card.getByText(/Help me diagnose/).textContent!;
  expect(prompt).toContain("code 7");
  expect(prompt).toContain("already exists");
  expect(prompt).toContain("/test/current/stata-mcp");
  expect(prompt).not.toContain("private diagnostic");
  await user.click(
    card.getByRole("button", { name: "Open in Terminal and send" }),
  );
  expect(desktop.openAgentHelp).toHaveBeenCalledExactlyOnceWith(
    "claude",
    prompt,
  );
});
it("does not register over an existing entry", async () => {
  vi.mocked(desktop.previewAgent).mockResolvedValue({
    ...done,
    configured: false,
    before: "prior",
    diff: "-prior\n+new",
  });
  const { card } = await agentPage("OpenAI Codex");
  expect(card.getByText("-prior")).toBeTruthy();
  expect(card.queryByRole("button", { name: "Run" })).toBeNull();
  expect(card.getByRole("button", { name: "Apply" })).toBeTruthy();
});
