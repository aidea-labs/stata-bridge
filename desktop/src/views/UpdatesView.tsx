import { useState } from "react";
import {
  ArrowUpRight,
  Download,
  Monitor,
  RefreshCw,
  Terminal,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { SettingsPage } from "@/components/common/SettingsPage";
import { desktop } from "@/lib/desktop";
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
      </div>
    </SettingsPage>
  );
}
