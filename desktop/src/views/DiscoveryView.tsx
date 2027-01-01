import { useEffect, useState } from "react";
import { ArrowLeft, Check, RefreshCw, Terminal } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Field, FieldGroup } from "@/components/ui/field";
import {
  ConfigError,
  PathText,
  SettingsPage,
} from "@/components/common/SettingsPage";
import { useConfiguration } from "@/hooks/useConfiguration";
import { desktop, type Installation } from "@/lib/desktop";
import { useText } from "@/lib/language";

export function DiscoveryView({
  returnToSettings,
}: {
  returnToSettings?: () => void;
}) {
  const t = useText();
  const { config, error, refresh } = useConfiguration();
  const [found, setFound] = useState<Installation[]>();
  const [scanId, setScanId] = useState(0);
  const [scanFailed, setScanFailed] = useState(false);
  const [path, setPath] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<
    "writeConfig" | "invalidStata" | "readConfig"
  >();

  useEffect(() => {
    let current = true;
    setFound(undefined);
    setScanFailed(false);
    desktop
      .discover()
      .then((list) => {
        if (current) setFound(list);
      })
      .catch(() => {
        if (current) setScanFailed(true);
      });
    return () => {
      current = false;
    };
  }, [scanId]);

  async function select(value: string | null) {
    if (saving) return;
    setSaving(true);
    setSaveError(undefined);
    try {
      await desktop.select(value);
      if (returnToSettings) returnToSettings();
      else {
        refresh();
        setPath("");
        setScanId((id) => id + 1);
      }
    } catch (err) {
      setSaveError(
        err === "invalidStata" || err === "readConfig" ? err : "writeConfig",
      );
    } finally {
      setSaving(false);
    }
  }

  function choice(value: string | null, usable = true) {
    const selected =
      config &&
      (value === null
        ? !config.stataPath
        : value === (config.installation?.path ?? config.stataPath));
    if (selected)
      return (
        <span className="inline-flex shrink-0 items-center gap-1 text-label">
          <Check className="size-4" />
          {t.selected}
        </span>
      );
    return (
      <Button
        disabled={!usable || saving || !config || error}
        onClick={() => select(value)}
      >
        {t.use}
      </Button>
    );
  }

  return (
    <SettingsPage
      title={t.discovery}
      action={
        returnToSettings && (
          <Button variant="ghost" onClick={returnToSettings}>
            <ArrowLeft />
            {t.back}
          </Button>
        )
      }
    >
      <div className="-mt-3 flex items-center justify-between gap-2 text-muted-foreground">
        <p>{t.pick}</p>
        <Button
          disabled={!found && !scanFailed}
          onClick={() => {
            refresh();
            setScanId((id) => id + 1);
          }}
        >
          <RefreshCw />
          {t.refresh}
        </Button>
      </div>
      <FieldGroup title={t.installations}>
        {error && <ConfigError retry={refresh} />}
        {scanFailed || !found || !found.length ? (
          <p className="px-5 py-4 text-muted-foreground" role="status">
            {scanFailed ? t.scanError : found ? t.empty : t.scanning}
          </p>
        ) : (
          found.map((app) => (
            <Field
              key={app.path}
              label={app.name}
              icon={Terminal}
              description={
                <>
                  <PathText path={app.path} />
                  {!app.usable && t.notFound}
                </>
              }
            >
              {choice(app.path, app.usable)}
            </Field>
          ))
        )}
        <div className="flex items-center justify-between gap-2 px-5 py-3">
          <span>{t.auto}</span>
          {choice(null)}
        </div>
      </FieldGroup>
      <form
        className="grid gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          if (path.trim()) void select(path.trim());
        }}
      >
        <label className="font-medium" htmlFor="stata-path">
          {t.custom}
        </label>
        <div className="flex items-center gap-2">
          <input
            autoComplete="off"
            id="stata-path"
            value={path}
            onChange={(e) => {
              setPath(e.target.value);
              setSaveError(undefined);
            }}
            placeholder={t.pathHint}
            className="h-9 min-w-0 flex-1 rounded-lg border border-sidebar-border px-3 font-mono text-label font-normal focus-visible:outline-sidebar-ring"
          />
          <Button
            type="submit"
            disabled={!path.trim() || saving || error || !config}
          >
            {t.save}
          </Button>
        </div>
        {saveError && (
          <p role="alert" className="text-red-600 dark:text-red-400">
            {t[saveError]}
          </p>
        )}
        {config?.overridePath && (
          <p className="text-muted-foreground">{t.override}</p>
        )}
      </form>
    </SettingsPage>
  );
}
