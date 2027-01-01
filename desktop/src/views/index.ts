import { Compass, House, Plug, RefreshCw, Settings } from "lucide-react";

export const views = {
  home: { icon: House, group: "Workspace" },
  discovery: { icon: Compass, group: "Workspace" },
  agents: { icon: Plug, group: "Workspace" },
  updates: { icon: RefreshCw, group: "System" },
  settings: { icon: Settings, group: "System" },
} as const;

export type ViewId = keyof typeof views;
export type ViewGroup = (typeof views)[ViewId]["group"];

export function groupItems(group: ViewGroup) {
  return (Object.keys(views) as ViewId[]).filter(
    (id) => views[id].group === group,
  );
}
