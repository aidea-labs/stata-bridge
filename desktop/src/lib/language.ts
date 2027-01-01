import { createContext, useContext, useEffect, useState } from "react";

const en = {
  home: "Home",
  discovery: "Discovery",
  agents: "Agents",
  updates: "Updates",
  settings: "Settings",
  Workspace: "Workspace",
  System: "System",
  main: "Main",
  collapse: "Collapse sidebar",
  expand: "Expand sidebar",
  general: "General",
  configure: "Configure",
  language: "Language",
  system: "System default",
  languageHint: "Choose the language for this app.",
  defaultStata: "Default Stata",
  change: "Change",
  configFile: "Configuration file",
  shared: "Shared with the CLI and MCP server.",
  auto: "Auto-detect",
  notFound: "Installation unavailable",
  override:
    "STATA_APP_PATH overrides the default for processes that inherit it.",
  copy: "Copy path",
  copied: "Copied",
  copyFailed: "Could not copy the path.",
  readConfig: "Could not read config.toml. Check its format and permissions.",
  writeConfig: "Could not save config.toml. Check your write permissions.",
  preferencesError: "Could not save this preference on this device.",
  invalidStata:
    "Choose a valid Stata installation with a working executable and library.",
  retry: "Retry",
  loading: "Loading…",
  back: "Back to Settings",
  refresh: "Scan again",
  installations: "Stata installations",
  scanning: "Looking for Stata…",
  empty: "No Stata installation found. Enter the path below.",
  scanError: "Could not scan for Stata. Try again or enter a path below.",
  use: "Use",
  selected: "Selected",
  pick: "Choose a default for new CLI and MCP sessions.",
  custom: "Custom path",
  pathHint: "Absolute path to the Stata app or executable",
  save: "Use path",
};

const zh: typeof en = {
  home: "首页",
  discovery: "发现",
  agents: "智能体",
  updates: "更新",
  settings: "设置",
  Workspace: "工作区",
  System: "系统",
  main: "主导航",
  collapse: "折叠侧栏",
  expand: "展开侧栏",
  general: "通用",
  configure: "配置",
  language: "语言",
  system: "跟随系统",
  languageHint: "选择应用的显示语言。",
  defaultStata: "默认 Stata",
  change: "更改",
  configFile: "配置文件",
  shared: "与命令行和 MCP 服务共用。",
  auto: "自动检测",
  notFound: "安装路径不可用",
  override: "设置了 STATA_APP_PATH 的进程会优先使用环境变量里的路径。",
  copy: "复制路径",
  copied: "已复制",
  copyFailed: "无法复制路径。",
  readConfig: "无法读取 config.toml，请检查文件格式和权限。",
  writeConfig: "无法保存 config.toml，请检查写入权限。",
  preferencesError: "无法在此设备保存偏好设置。",
  invalidStata: "请选择有效的 Stata 安装，确保可执行文件和动态库可用。",
  retry: "重试",
  loading: "加载中…",
  back: "返回设置",
  refresh: "重新扫描",
  installations: "Stata 安装",
  scanning: "正在查找 Stata…",
  empty: "没有发现 Stata，请在下方输入安装路径。",
  scanError: "无法查找 Stata，请重试或在下方输入路径。",
  use: "使用",
  selected: "已选用",
  pick: "为新建的命令行和 MCP 会话选择默认 Stata。",
  custom: "自定义路径",
  pathHint: "Stata 应用或可执行文件的绝对路径",
  save: "使用此路径",
};

export type Language = "system" | "en" | "zh-CN";
export const LanguageContext = createContext(en);
export const useText = () => useContext(LanguageContext);

export function useLanguage(language: Language) {
  const [system, setSystem] = useState(navigator.language);
  useEffect(() => {
    const update = () => setSystem(navigator.language);
    window.addEventListener("languagechange", update);
    return () => window.removeEventListener("languagechange", update);
  }, []);
  const locale = language === "system" ? system : language;
  const chinese = /^zh(-|$)/i.test(locale);
  useEffect(() => {
    document.documentElement.lang = chinese ? "zh-CN" : "en";
  }, [chinese]);
  return chinese ? zh : en;
}
