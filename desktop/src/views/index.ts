import { Compass, House, Plug, RefreshCw, Settings } from "lucide-react";

export const views = {
  home: { label: "Home", icon: House, group: "Workspace" },
  discovery: { label: "Discovery", icon: Compass, group: "Workspace" },
  agents: { label: "Agents", icon: Plug, group: "Workspace" },
  updates: { label: "Updates", icon: RefreshCw, group: "System" },
  settings: { label: "Settings", icon: Settings, group: "System" },
} as const;

export type ViewId = keyof typeof views;
export type ViewGroup = (typeof views)[ViewId]["group"];

export function groupItems(group: ViewGroup) {
  return (Object.keys(views) as ViewId[]).filter(
    (id) => views[id].group === group,
  );
}
