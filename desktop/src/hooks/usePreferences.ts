import { useState } from "react";
import type { Language } from "@/lib/language";

const key = "stata-bridge.desktop.preferences";
type Preferences = { language: Language; autoCheck: boolean };
const defaults: Preferences = { language: "system", autoCheck: true };

function readPreferences(): Preferences {
  try {
    const saved = JSON.parse(localStorage.getItem(key) ?? "{}");
    return {
      language:
        saved.language === "zh-CN" || saved.language === "en"
          ? saved.language
          : "system",
      autoCheck:
        typeof saved.autoCheck === "boolean"
          ? saved.autoCheck
          : defaults.autoCheck,
    };
  } catch {
    return defaults;
  }
}

export function usePreferences() {
  const [preferences, setPreferences] = useState(readPreferences);
  const [saveFailed, setFailed] = useState(false);
  function update(changes: Partial<Preferences>) {
    const next = { ...preferences, ...changes };
    try {
      localStorage.setItem(key, JSON.stringify(next));
      setPreferences(next);
      setFailed(false);
    } catch {
      setFailed(true);
    }
  }
  return { ...preferences, update, saveFailed };
}
