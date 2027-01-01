import { useCallback, useEffect, useRef, useState } from "react";
import {
  desktop,
  type CheckResult,
  type Component,
  type ExternalInstall,
} from "@/lib/desktop";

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

function useExternalInstalls(updatesOpen: boolean) {
  const [items, setItems] = useState<ExternalInstall[]>([]);
  const [progress, setProgress] = useState<{
    path: string;
    status:
      | "externalBusy"
      | "externalDone"
      | "externalError"
      | "externalChanged";
  }>();
  const running = useRef(false);
  const [scanFailed, setScanFailed] = useState(false);
  useEffect(() => {
    if (running.current) return;
    let active = true;
    desktop
      .externalInstalls()
      .then((list) => {
        if (active && !running.current) {
          setItems(list);
          setScanFailed(false);
        }
      })
      .catch(() => {
        if (active) setScanFailed(true);
      });
    return () => {
      active = false;
    };
  }, [updatesOpen]);
  async function update(selected: ExternalInstall) {
    if (running.current) return;
    running.current = true;
    const path = selected.path;
    setProgress({ path, status: "externalBusy" });
    try {
      setItems(await desktop.updateExternal(selected));
      setProgress({ path, status: "externalDone" });
    } catch (error) {
      setProgress({
        path,
        status:
          error === "releaseChanged" ? "externalChanged" : "externalError",
      });
    } finally {
      running.current = false;
    }
  }
  return { items, progress, update, scanFailed };
}

export function useUpdates(autoCheck: boolean, updatesOpen: boolean) {
  const external = useExternalInstalls(updatesOpen);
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
    external,
    coreVersion,
    available,
    dismissed,
    dismiss: () => setDismissed(true),
    installing:
      external.progress?.status === "externalBusy" ||
      app.result.status === "installing" ||
      core.result.status === "installing",
  };
}
