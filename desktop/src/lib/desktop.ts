import { invoke } from "@tauri-apps/api/core";

export type Installation = { path: string; name: string; usable: boolean };
export type Configuration = {
  configPath: string;
  stataPath: string | null;
  installation: Installation | null;
  overridePath: string | null;
};
export const desktop = {
  configuration: () => invoke<Configuration>("get_configuration"),
  discover: () => invoke<Installation[]>("discover_stata"),
  select: (path: string | null) =>
    invoke<Configuration>("select_stata", { path }),
};
