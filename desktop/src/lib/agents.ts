import openai from "@lobehub/icons-static-svg/icons/openai.svg";
import claude from "@lobehub/icons-static-svg/icons/claudecode-color.svg";
import deepseek from "@lobehub/icons-static-svg/icons/deepseek-color.svg";

export const clients = [
  { id: "codex", name: "OpenAI Codex", icon: openai },
  { id: "claude", name: "Claude Code", icon: claude },
  { id: "deepseek", name: "DeepSeek Harness", icon: deepseek },
] as const;
