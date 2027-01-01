import { useState } from "react";
import { ChevronRight, X } from "lucide-react";
import {
  SidebarInset,
  SidebarProvider,
  SidebarTrigger,
} from "@/components/ui/sidebar";
import { views, type ViewId } from "@/views";
import { LanguageContext, useLanguage, useText } from "@/lib/language";
import { usePreferences } from "@/hooks/usePreferences";
import { useUpdates } from "@/hooks/useUpdates";
import { HomeView } from "@/views/HomeView";
import { desktop, type HomeAction } from "@/lib/desktop";
import { AgentsView } from "@/views/AgentsView";
import { DiscoveryView } from "@/views/DiscoveryView";
import { SettingsView } from "@/views/SettingsView";
import { UpdateNotice, UpdatesView } from "@/views/UpdatesView";
import { AppSidebar } from "./AppSidebar";

function ViewHeader({ active }: { active: ViewId }) {
  const t = useText();

  return (
    <header
      data-tauri-drag-region="deep"
      className="flex h-titlebar shrink-0 items-center gap-2 pl-3 pr-4 text-body select-none"
    >
      <SidebarTrigger />
      <span aria-hidden="true" className="mr-2 h-4 w-px bg-sidebar-border" />
      <div className="flex items-center gap-2.5">
        <span className="text-muted-foreground">{t[views[active].group]}</span>
        <ChevronRight
          aria-hidden="true"
          className="size-3.5 text-muted-foreground"
        />
        <span>{t[active]}</span>
      </div>
    </header>
  );
}

export function AppLayout() {
  const [active, setActive] = useState<ViewId>("home");

  const preferences = usePreferences();
  const t = useLanguage(preferences.language);
  const updates = useUpdates(preferences.autoCheck, active === "updates");
  const [fromSettings, setFromSettings] = useState(false);
  const [actionError, setActionError] = useState<
    | "openFolderError"
    | "openTerminalError"
    | "coreMissing"
    | "invalidStata"
    | "openError"
    | "readConfig"
  >();
  async function open(action: HomeAction) {
    setActionError(undefined);
    try {
      await desktop.homeAction(action);
    } catch (error) {
      switch (error) {
        case "openTerminalError":
        case "openFolderError":
        case "coreMissing":
        case "invalidStata":
        case "readConfig":
          setActionError(error);
          break;
        default:
          setActionError("openError");
      }
    }
  }
  function select(id: ViewId) {
    setActionError(undefined);
    setFromSettings(false);
    setActive(id);
    if (id === "updates") updates.dismiss();
  }
  function changeStata() {
    setFromSettings(true);
    setActive("discovery");
  }

  return (
    <LanguageContext.Provider value={t}>
      <SidebarProvider>
        <AppSidebar
          active={active}
          onSelect={select}
          onGithub={() => open("github")}
        />
        <div className="flex min-w-0 flex-1 flex-col">
          <ViewHeader active={active} />
          <SidebarInset key={active} data-view={active} aria-label={t[active]}>
            {actionError && (
              <div
                role="alert"
                className="mx-6 flex items-center justify-between gap-2 rounded-lg bg-red-500/10 px-3 py-2 text-label text-red-700 dark:text-red-300"
              >
                {t[actionError]}
                <button
                  type="button"
                  aria-label={t.dismissError}
                  onClick={() => setActionError(undefined)}
                >
                  <X className="size-4" />
                </button>
              </div>
            )}
            {active === "home" && (
              <HomeView
                coreVersion={updates.coreVersion}
                onSelect={select}
                onOpen={open}
              />
            )}
            {active === "settings" && (
              <SettingsView
                preferences={preferences}
                changeStata={changeStata}
              />
            )}
            {active === "discovery" && (
              <DiscoveryView
                returnToSettings={
                  fromSettings ? () => select("settings") : undefined
                }
              />
            )}
            {active === "agents" && <AgentsView />}
            {active === "updates" && <UpdatesView updates={updates} />}
          </SidebarInset>
        </div>
        {active !== "updates" &&
          updates.available.length > 0 &&
          !updates.dismissed && (
            <UpdateNotice
              available={updates.available}
              dismiss={updates.dismiss}
              onView={() => select("updates")}
            />
          )}
      </SidebarProvider>
    </LanguageContext.Provider>
  );
}
