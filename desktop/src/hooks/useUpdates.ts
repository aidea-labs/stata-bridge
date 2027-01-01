import { useCallback, useEffect, useRef, useState } from "react";
import { desktop, type CheckResult, type Component } from "@/lib/desktop";

type UpdateState =
  | CheckResult
  | {
      status:
        | "idle"
        | "checking"
        | "installError"
        | "releaseChanged"
        | "coreMissing";
    }
  | { status: "installing" | "installed"; version: string };

function useComponentUpdate(component: Component) {
  const [result, setResult] = useState<UpdateState>({ status: "idle" });
  const running = useRef(false);
  const check = useCallback(async () => {
    if (running.current) return;
    running.current = true;
    setResult({ status: "checking" });
    try {
      setResult(await desktop.check(component));
    } catch (error) {
      setResult({ status: error === "coreMissing" ? error : "error" });
    } finally {
      running.current = false;
    }
  }, [component]);

  async function install() {
    if (running.current || result.status !== "available") return;
    running.current = true;
    const { version } = result;
    setResult({ status: "installing", version });
    try {
      await desktop.install(component, version);
      setResult({ status: "installed", version });
    } catch (error) {
      setResult({
        status:
          error === "releaseChanged" || error === "unsupported"
            ? error
            : "installError",
      });
    } finally {
      running.current = false;
    }
  }
  return { component, result, check, install };
}

export function useUpdates(autoCheck: boolean) {
  const app = useComponentUpdate("desktop");
  const core = useComponentUpdate("core");
  const [dismissed, setDismissed] = useState(false);
  const [coreVersion, setCoreVersion] = useState<string | null>();
  const atStartup = useRef(autoCheck);
  const checkApp = app.check;
  const checkCore = core.check;
  useEffect(() => {
    if (atStartup.current) {
      atStartup.current = false;
      void checkApp();
      void checkCore();
    }
  }, [checkApp, checkCore]);
  useEffect(() => {
    let active = true;
    desktop.coreVersion().then(
      (v) => {
        if (active) setCoreVersion(v);
      },
      () => {
        if (active) setCoreVersion(null);
      },
    );
    return () => {
      active = false;
    };
  }, [core.result.status === "installed"]);
  const available = [app, core].flatMap(({ component, result }) =>
    result.status === "available"
      ? [{ component, version: result.version }]
      : [],
  );
  return {
    app,
    core,
    coreVersion,
    available,
    dismissed,
    dismiss: () => setDismissed(true),
    installing:
      app.result.status === "installing" || core.result.status === "installing",
  };
}
