import { useState } from "react";
import {
  Check,
  ChevronRight,
  Copy,
  FileSliders,
  Languages,
  RefreshCw,
  Terminal,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Field, FieldGroup } from "@/components/ui/field";
import { Select } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import {
  ConfigError,
  PathText,
  SettingsPage,
} from "@/components/common/SettingsPage";
import { useConfiguration } from "@/hooks/useConfiguration";
import type { usePreferences } from "@/hooks/usePreferences";
import { useText, type Language } from "@/lib/language";

function ConfigFile({ path }: { path: string }) {
  const t = useText();
  const [feedback, setFeedback] = useState<"copied" | "copyFailed" | null>(
    null,
  );
  async function copy() {
    try {
      await navigator.clipboard.writeText(path);
      setFeedback("copied");
    } catch {
      setFeedback("copyFailed");
    }
  }
  return (
    <Field
      icon={FileSliders}
      label={t.configFile}
      description={
        <>
          <PathText path={path} />
          {feedback && <span role="status">{t[feedback]}</span>}
        </>
      }
    >
      <Button
        variant="ghost"
        className="w-8 px-0"
        aria-label={t.copy}
        title={t.copy}
        onClick={copy}
        onBlur={() => setFeedback(null)}
      >
        {feedback === "copied" ? <Check /> : <Copy />}
      </Button>
    </Field>
  );
}

export function SettingsView({
  preferences,
  changeStata,
}: {
  preferences: ReturnType<typeof usePreferences>;
  changeStata: () => void;
}) {
  const t = useText();
  const { config, error, refresh } = useConfiguration();
  return (
    <SettingsPage title={t.settings}>
      <FieldGroup title={t.general}>
        <Field icon={Languages} label={t.language} description={t.languageHint}>
          <Select<Language>
            label={t.language}
            value={preferences.language}
            onChange={(language) => preferences.update({ language })}
            items={[
              { value: "system", label: t.system },
              { value: "en", label: "English" },
              { value: "zh-CN", label: "简体中文" },
            ]}
          />
        </Field>
        <Field
          icon={RefreshCw}
          label={t.automatic}
          description={t.automaticHint}
        >
          <Switch
            aria-label={t.automatic}
            checked={preferences.autoCheck}
            onCheckedChange={(autoCheck) => preferences.update({ autoCheck })}
          />
        </Field>
        {preferences.saveFailed && (
          <p role="alert" className="px-5 py-3">
            {t.preferencesError}
          </p>
        )}
      </FieldGroup>
      <FieldGroup title={t.configure}>
        {error ? (
          <ConfigError retry={refresh} />
        ) : !config ? (
          <p role="status" className="px-5 py-4 text-muted-foreground">
            {t.loading}
          </p>
        ) : (
          <>
            <Field
              icon={Terminal}
              label={t.defaultStata}
              description={
                <div className="grid gap-1">
                  {config.stataPath ? (
                    <>
                      <span>
                        {config.installation?.usable
                          ? config.installation.name
                          : t.notFound}
                      </span>
                      <PathText path={config.stataPath} />
                    </>
                  ) : (
                    t.auto
                  )}
                  {config.overridePath && (
                    <div>
                      {t.override}
                      <PathText path={config.overridePath} />
                    </div>
                  )}
                </div>
              }
            >
              <Button onClick={changeStata}>
                {t.change}
                <ChevronRight aria-hidden />
              </Button>
            </Field>
            <ConfigFile path={config.configPath} />
          </>
        )}
      </FieldGroup>
      <p className="-mt-4 text-caption text-muted-foreground compact:-mt-2">
        {t.shared}
      </p>
    </SettingsPage>
  );
}
