import type { Client } from "./agents";
import { Channel, invoke } from "@tauri-apps/api/core";

export type HomeAction =
  | "terminal"
  | "configFolder"
  | "documentation"
  | "github";
export type Installation = { path: string; name: string; usable: boolean };
export type Configuration = {
  configPath: string;
  stataPath: string | null;
  installation: Installation | null;
  overridePath: string | null;
};
export type ExternalInstall = {
  path: string;
  version: string | null;
  method: "local" | "cargo" | "dist" | "unknown";
  source: string | null;
};
export type Agent = Client["id"];
export type AgentPreview = {
  path: string;
  revision: string;
  name: string;
  before: string | null;
  after: string;
  configured: boolean;
  cli: string | null;
  diff: string;
};
export type Component = "desktop" | "core";
export type CheckResult =
  | { status: "upToDate" | "notPublished" | "unsupported" | "error" }
  | { status: "available"; version: string };

export const desktop = {
  activeStata: () => invoke<Installation | null>("active_stata"),
  homeAction: (action: HomeAction) => invoke<void>("home_action", { action }),
  configuration: () => invoke<Configuration>("get_configuration"),
  discover: () => invoke<Installation[]>("discover_stata"),
  select: (path: string | null) =>
    invoke<Configuration>("select_stata", { path }),
  externalInstalls: () => invoke<ExternalInstall[]>("external_installs"),
  updateExternal: (selected: ExternalInstall) =>
    invoke<ExternalInstall[]>("update_external", { selected }),
  previewAgent: (agent: Agent) =>
    invoke<AgentPreview>("preview_agent", { agent }),
  applyAgent: (agent: Agent, revision: string) =>
    invoke<AgentPreview>("apply_agent", { agent, revision }),
  runAgent: (
    agent: Agent,
    revision: string,
    onLine: (text: string) => void,
  ) => {
    const output = new Channel<string>();
    output.onmessage = onLine;
    return invoke<{ exitCode: number; preview: AgentPreview | null }>(
      "run_agent",
      { agent, revision, output },
    );
  },
  openAgentHelp: (agent: Agent, prompt: string) =>
    invoke<void>("open_agent_help", { agent, prompt }),
  agentCommand: () => invoke<string>("agent_command"),
  coreVersion: () => invoke<string>("core_version"),
  check: (component: Component) =>
    invoke<CheckResult>(
      component === "desktop" ? "check_desktop_update" : "check_core_update",
    ),
  install: (component: Component, version: string) =>
    invoke<void>("install_update", { component, version }),
  releases: () => invoke<void>("open_releases"),
};
