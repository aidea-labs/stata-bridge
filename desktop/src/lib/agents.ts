import openai from "@lobehub/icons-static-svg/icons/openai.svg";
import claude from "@lobehub/icons-static-svg/icons/claudecode-color.svg";
import deepseek from "@lobehub/icons-static-svg/icons/deepseek-color.svg";
import cursor from "@lobehub/icons-static-svg/icons/cursor.svg";
import workbuddy from "@lobehub/icons-static-svg/icons/workbuddy-color.svg";
import { useIsChinese } from "./language";

const clients = [
  {
    id: "codex",
    name: "OpenAI Codex",
    icon: openai,
    cli: true,
    monochrome: true,
  },
  {
    id: "claude",
    name: "Claude Code",
    icon: claude,
    cli: true,
    monochrome: false,
  },
  {
    id: "deepseek",
    name: "DeepSeek Harness",
    icon: deepseek,
    cli: false,
    monochrome: false,
  },
  { id: "cursor", name: "Cursor", icon: cursor, cli: false, monochrome: true },
] as const;

const chineseClients = [
  ...clients,
  {
    id: "workbuddy",
    name: "WorkBuddy",
    icon: workbuddy,
    cli: false,
    monochrome: false,
  },
] as const;

export type Client = (typeof chineseClients)[number];

export function useClients(): readonly Client[] {
  return useIsChinese() ? chineseClients : clients;
}
