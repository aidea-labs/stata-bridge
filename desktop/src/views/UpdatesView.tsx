import { useEffect, useRef, useState } from "react";
import {
  ArrowUpRight,
  Download,
  Monitor,
  RefreshCw,
  Terminal,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { SettingsPage, PathText } from "@/components/common/SettingsPage";
import { desktop, type ExternalInstall } from "@/lib/desktop";
import { useText } from "@/lib/language";
import type { useUpdates } from "@/hooks/useUpdates";
import { version } from "../../package.json";

type Updates = ReturnType<typeof useUpdates>;

export function UpdateNotice({
  available,
  onView,
  dismiss,
}: {
  available: Updates["available"];
  onView: () => void;
  dismiss: () => void;
}) {
  const t = useText();
  return (
    <div
      role="status"
      className="fixed right-4 bottom-4 z-30 flex max-w-[90vw] items-center gap-3 rounded-xl border border-sidebar-border bg-background py-3 pr-2 pl-4 shadow-lg"
    >
      <div className="text-label">
        {available.map(({ component, version }) => (
          <div key={component}>
            {component === "desktop" ? t.available : t.coreAvailable} · v
            {version}
          </div>
        ))}
      </div>
      <Button onClick={onView}>{t.view}</Button>
      <Button
        variant="ghost"
        className="size-7 px-0"
        onClick={dismiss}
        aria-label={t.dismiss}
      >
        <X />
      </Button>
    </div>
  );
}

function UpdateCard({
  update,
  current,
  installing,
}: {
  update: Updates["app"];
  current: string | null | undefined;
  installing: boolean;
}) {
  const t = useText();
  const { component, result, check, install } = update;
  const [openFailed, setFailed] = useState(false);
  const isCore = component === "core";
  const Icon = isCore ? Terminal : Monitor;
  const label = isCore ? "Stata Bridge Core" : "Stata Bridge Desktop";
  const status = result.status;
  const message = {
    idle: current === null ? t.coreMissing : "",
    checking: t.checking,
    available: isCore ? t.coreAvailable : t.available,
    error: t.updateError,
    notPublished: isCore ? t.coreNotPublished : t.notPublished,
    upToDate: isCore ? t.coreCurrent : t.upToDate,
    unsupported: t.unsupported,
    coreMissing: t.coreMissing,
    releaseChanged: t.releaseChanged,
    installing: t.installing,
    installed: isCore ? t.coreInstalled : t.desktopInstalled,
    installError: t.installError,
  }[status];
  const ready = status === "available";
  const installed = status === "installed";
  const busy = status === "checking" || status === "installing";
  const displayed = isCore && installed ? result.version : current;
  return (
    <section
      aria-label={label}
      className="grid gap-4 rounded-xl border border-sidebar-border px-5 py-5 compact:p-4"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <Icon aria-hidden className="size-5 shrink-0" />
          <div className="space-y-1">
            <h2 className="font-medium">{label}</h2>
            <div className="text-caption text-muted-foreground">
              {displayed && <span>v{displayed}</span>}
              {"version" in result && displayed !== result.version && (
                <span className="text-foreground"> → v{result.version}</span>
              )}
            </div>
          </div>
        </div>
        {(!installed || isCore) && (
          <Button
            variant={ready ? "primary" : "outline"}
            disabled={busy || installing}
            onClick={() => {
              setFailed(false);
              void (ready ? install() : check());
            }}
          >
            {ready ? (
              <Download />
            ) : (
              <RefreshCw className={busy ? "motion-safe:animate-spin" : ""} />
            )}
            {ready
              ? t.install
              : status === "installing"
                ? t.installing
                : status === "checking"
                  ? t.checking
                  : t.checkNow}
          </Button>
        )}
      </div>
      <p className="text-label text-muted-foreground">
        {isCore ? t.coreHint : t.desktopHint}
      </p>
      {message && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-sidebar-border pt-3 text-label">
          <span role="status">{message}</span>
          {(ready || status === "installError" || status === "unsupported") && (
            <Button
              variant="ghost"
              onClick={() => desktop.releases().catch(() => setFailed(true))}
            >
              {t.releasePage}
              <ArrowUpRight />
            </Button>
          )}
        </div>
      )}
      {openFailed && <p role="alert">{t.openError}</p>}
    </section>
  );
}

function ExternalUpdates({ updates }: { updates: Updates }) {
  const t = useText();
  const { items, progress, update } = updates.external;
  const [selected, setSelected] = useState<ExternalInstall>();
  const confirmation = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (selected) confirmation.current?.scrollIntoView?.({ block: "nearest" });
  }, [selected]);
  if (updates.external.scanFailed)
    return <p role="alert">{t.externalScanFailed}</p>;
  if (!items.length) return null;
  return (
    <section aria-label={t.external} className="space-y-3 pt-2">
      <h2 className="text-heading">{t.external}</h2>
      <p className="text-label text-muted-foreground">{t.externalHint}</p>
      <div className="divide-y divide-sidebar-border rounded-xl border border-sidebar-border">
        {items.map((item) => {
          const active = selected === item;
          const status =
            progress?.path === item.path ? progress.status : undefined;
          return (
            <div className="space-y-3 px-5 py-4" key={item.path}>
              <div className="flex items-center justify-between gap-4">
                <div className="min-w-0 space-y-1">
                  <div className="font-medium">
                    stata-cli{" "}
                    {item.version && (
                      <span className="text-caption text-muted-foreground">
                        v{item.version}
                      </span>
                    )}
                  </div>
                  <PathText path={item.path} />
                </div>
                {item.method !== "unknown" && !active && (
                  <Button
                    disabled={updates.installing}
                    onClick={() => setSelected(item)}
                  >
                    {status === "externalBusy" ? t.externalBusy : t.manual}
                  </Button>
                )}
              </div>
              {item.method === "unknown" && (
                <p className="text-label text-muted-foreground">
                  {t.unknownAction}
                </p>
              )}
              {active && (
                <div
                  ref={confirmation}
                  className="scroll-mb-6 space-y-2 text-label"
                >
                  <p>
                    {item.method === "local"
                      ? t.localAction
                      : item.method === "cargo"
                        ? t.cargoAction
                        : t.distAction}
                  </p>
                  {item.source && <PathText path={item.source} />}
                  <div className="flex justify-end gap-2">
                    <Button onClick={() => setSelected(undefined)}>
                      {t.cancel}
                    </Button>
                    <Button
                      variant="primary"
                      disabled={updates.installing}
                      onClick={() => {
                        setSelected(undefined);
                        void update(item);
                      }}
                    >
                      {t.confirmUpdate}
                    </Button>
                  </div>
                </div>
              )}
              {!active && status && status !== "externalBusy" && (
                <p role="status" className="text-label">
                  {t[status]}
                </p>
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}

export function UpdatesView({ updates }: { updates: Updates }) {
  return (
    <SettingsPage title={useText().updates}>
      <div className="grid gap-4">
        <UpdateCard
          update={updates.app}
          current={version}
          installing={updates.installing}
        />
        <UpdateCard
          update={updates.core}
          current={updates.coreVersion}
          installing={updates.installing}
        />
        <ExternalUpdates updates={updates} />
      </div>
    </SettingsPage>
  );
}
