import { invoke } from "@tauri-apps/api/core";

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
export type Component = "desktop" | "core";
export type CheckResult =
  | { status: "upToDate" | "notPublished" | "unsupported" | "error" }
  | { status: "available"; version: string };

export const desktop = {
  configuration: () => invoke<Configuration>("get_configuration"),
  discover: () => invoke<Installation[]>("discover_stata"),
  select: (path: string | null) =>
    invoke<Configuration>("select_stata", { path }),
  externalInstalls: () => invoke<ExternalInstall[]>("external_installs"),
  updateExternal: (selected: ExternalInstall) =>
    invoke<ExternalInstall[]>("update_external", { selected }),
  coreVersion: () => invoke<string>("core_version"),
  check: (component: Component) =>
    invoke<CheckResult>(
      component === "desktop" ? "check_desktop_update" : "check_core_update",
    ),
  install: (component: Component, version: string) =>
    invoke<void>("install_update", { component, version }),
  releases: () => invoke<void>("open_releases"),
};
