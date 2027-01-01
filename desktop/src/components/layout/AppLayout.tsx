import { useState } from "react";
import { ChevronRight } from "lucide-react";
import {
  SidebarInset,
  SidebarProvider,
  SidebarTrigger,
} from "@/components/ui/sidebar";
import { views, type ViewId } from "@/views";
import { LanguageContext, useLanguage, useText } from "@/lib/language";
import { usePreferences } from "@/hooks/usePreferences";
import { useUpdates } from "@/hooks/useUpdates";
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
  function select(id: ViewId) {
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
        <AppSidebar active={active} onSelect={select} />
        <div className="flex min-w-0 flex-1 flex-col">
          <ViewHeader active={active} />
          <SidebarInset key={active} data-view={active} aria-label={t[active]}>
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
