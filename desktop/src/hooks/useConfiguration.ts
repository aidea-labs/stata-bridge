import { useCallback, useEffect, useState } from "react";
import { desktop, type Configuration } from "@/lib/desktop";

export function useConfiguration() {
  const [config, setConfig] = useState<Configuration>();
  const [error, setError] = useState(false);
  const [refreshKey, setKey] = useState(0);
  const refresh = useCallback(() => setKey((key) => key + 1), []);
  useEffect(() => {
    let active = true;
    setError(false);
    desktop
      .configuration()
      .then((value) => {
        if (active) setConfig(value);
      })
      .catch(() => {
        if (active) setError(true);
      });
    window.addEventListener("focus", refresh);
    return () => {
      active = false;
      window.removeEventListener("focus", refresh);
    };
  }, [refreshKey, refresh]);
  return { config, error, refresh };
}
