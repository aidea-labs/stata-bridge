import { useEffect, useState } from "react";
import {
  ArrowRight,
  ArrowUpRight,
  BookOpen,
  ChartNoAxesColumn,
  FolderOpen,
  RefreshCw,
  Terminal,
} from "lucide-react";
import github from "@lobehub/icons-static-svg/icons/github.svg";
import { version } from "../../package.json";
import { PathText, SettingsPage } from "@/components/common/SettingsPage";
import { Button } from "@/components/ui/button";
import { useClients, type Client } from "@/lib/agents";
import {
  desktop,
  type Agent,
  type HomeAction,
  type Installation,
} from "@/lib/desktop";
import { useText } from "@/lib/language";
import type { ViewId } from "@/views";

type ClientStatus =
  | "agentReady"
  | "notConfigured"
  | "otherPath"
  | "unavailableStatus";

async function statusFor(agent: Agent): Promise<ClientStatus> {
  try {
    const preview = await desktop.previewAgent(agent);
    if (preview.configured) return "agentReady";
    return preview.before ? "otherPath" : "notConfigured";
  } catch {
    return "unavailableStatus";
  }
}

function useOverview(clients: readonly Client[]) {
  const [stata, setStata] = useState<Installation | null>();
  const [error, setError] = useState<"readConfig" | "scanError">();
  const [statuses, setStatuses] = useState<ClientStatus[]>([]);
  const [refreshKey, setRefreshKey] = useState(0);
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    let active = true;
    function refresh() {
      setRefreshKey((n) => n + 1);
    }
    window.addEventListener("focus", refresh);
    setLoading(true);
    const detection = desktop.activeStata().then(
      (result) => {
        if (active) {
          setStata(result);
          setError(undefined);
        }
      },
      (cause) => {
        if (active) {
          setStata(null);
          setError(cause === "readConfig" ? "readConfig" : "scanError");
        }
      },
    );
    const connections = Promise.all(
      clients.map((client) => statusFor(client.id)),
    ).then((list) => {
      if (active) setStatuses(list);
    });
    Promise.all([detection, connections]).then(() => {
      if (active) setLoading(false);
    });
    return () => {
      active = false;
      window.removeEventListener("focus", refresh);
    };
  }, [clients, refreshKey]);
  return {
    stata,
    error,
    statuses,
    loading,
    refresh: () => setRefreshKey((n) => n + 1),
  };
}

export function HomeView({
  coreVersion,
  onSelect,
  onOpen,
}: {
  coreVersion: string | null | undefined;
  onSelect: (view: ViewId) => void;
  onOpen: (action: HomeAction) => Promise<void>;
}) {
  const t = useText();
  const clients = useClients();
  const { stata, error, statuses, loading, refresh } = useOverview(clients);
  const [launching, setLaunching] = useState(false);
  async function launch() {
    setLaunching(true);
    try {
      await onOpen("terminal");
    } finally {
      setLaunching(false);
    }
  }
  const empty =
    statuses.length > 0 &&
    statuses.every((status) => status === "notConfigured");
  return (
    <SettingsPage
      title={t.welcome}
      action={
        <Button
          variant="ghost"
          className="size-8 px-0"
          disabled={loading}
          onClick={refresh}
          aria-label={t.refreshStatus}
          title={t.refreshStatus}
        >
          <RefreshCw className={loading ? "motion-safe:animate-spin" : ""} />
        </Button>
      }
    >
      <section className="space-y-4 rounded-xl border border-sidebar-border p-5 compact:space-y-3 compact:p-4">
        <div className="flex items-start gap-3">
          <span className="grid size-10 shrink-0 place-items-center rounded-lg bg-sidebar-accent">
            <ChartNoAxesColumn className="size-6" aria-hidden />
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-heading">
                {stata === undefined
                  ? t.loading
                  : (stata?.name ?? (error ? t.defaultStata : t.noStata))}
              </h2>
              {stata?.usable && (
                <span className="inline-flex items-center gap-1.5 rounded-full bg-emerald-500/10 px-2 py-0.5 text-caption font-medium text-emerald-800 dark:text-emerald-300">
                  <span className="size-1.5 rounded-full bg-emerald-500" />
                  {t.availableStata}
                </span>
              )}
            </div>
            <div className="mt-1 text-label text-muted-foreground">
              {stata ? (
                <PathText path={stata.path} />
              ) : (
                stata === null && (error ? t[error] : t.missingHint)
              )}
              {stata && !stata.usable && <p>{t.missingHint}</p>}
            </div>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {stata?.usable && (
            <Button
              variant="primary"
              onClick={launch}
              disabled={launching || !coreVersion}
            >
              <Terminal />
              {t.launchCli}
            </Button>
          )}
          <Button
            variant={stata?.usable ? "outline" : "primary"}
            onClick={() => onSelect("discovery")}
          >
            {stata?.usable ? t.change : t.findStata}
          </Button>
          {coreVersion === null && (
            <span role="alert" className="text-label">
              {t.coreMissing}
            </span>
          )}
        </div>
      </section>
      <section className="space-y-2">
        <div className="flex items-center justify-between gap-3">
          <h2 className="text-heading">{t.agentStatus}</h2>
          <Button
            variant="ghost"
            className="-mr-2 px-2"
            onClick={() => onSelect("agents")}
          >
            {empty ? t.connectAgents : t.manageAgents}
            <ArrowRight />
          </Button>
        </div>
        <ul className="divide-y divide-sidebar-border rounded-xl border border-sidebar-border">
          {clients.map((client, i) => {
            const status = statuses[i];
            return (
              <li
                key={client.id}
                className="flex items-center gap-3 px-5 py-3 compact:px-4 compact:py-2"
              >
                <img
                  className={
                    client.monochrome ? "size-5 dark:invert" : "size-5"
                  }
                  src={client.icon}
                  alt=""
                />
                <span className="text-body font-medium">{client.name}</span>
                <span className="ml-auto inline-flex items-center gap-2 text-label text-muted-foreground">
                  <span
                    className={
                      "size-1.5 rounded-full " +
                      (status === "agentReady"
                        ? "bg-emerald-500"
                        : status === "otherPath" ||
                            status === "unavailableStatus"
                          ? "bg-amber-500"
                          : "bg-neutral-400")
                    }
                  />
                  {status ? t[status] : t.loading}
                </span>
              </li>
            );
          })}
        </ul>
      </section>
      <section className="space-y-3 compact:space-y-2">
        <h2 className="text-heading">{t.shortcuts}</h2>
        <div className="grid grid-cols-3 gap-3 compact:gap-2">
          <Button className="h-10" onClick={() => onOpen("configFolder")}>
            <FolderOpen />
            {t.openFolder}
          </Button>
          <Button className="h-10" onClick={() => onOpen("documentation")}>
            <BookOpen />
            {t.documentation}
            <ArrowUpRight className="text-muted-foreground" />
          </Button>
          <Button className="h-10" onClick={() => onOpen("github")}>
            <img src={github} alt="" className="size-4 dark:invert" />
            GitHub
            <ArrowUpRight className="text-muted-foreground" />
          </Button>
        </div>
      </section>
      <footer className="flex items-center gap-2 text-caption text-muted-foreground">
        <span>Desktop v{version}</span>
        {coreVersion && (
          <>
            <span aria-hidden>·</span>
            <span>Core v{coreVersion}</span>
          </>
        )}
      </footer>
    </SettingsPage>
  );
}
