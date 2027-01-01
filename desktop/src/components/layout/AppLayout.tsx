import { useState } from "react";
import { ChevronRight } from "lucide-react";
import {
  SidebarInset,
  SidebarProvider,
  SidebarTrigger,
} from "@/components/ui/sidebar";
import { views, type ViewId } from "@/views";
import { AppSidebar } from "./AppSidebar";

function ViewHeader({ active }: { active: ViewId }) {
  const { group, label } = views[active];

  return (
    <header
      data-tauri-drag-region="deep"
      className="flex h-titlebar shrink-0 items-center gap-2 pl-3 pr-4 text-body select-none"
    >
      <SidebarTrigger />
      <span aria-hidden="true" className="mr-2 h-4 w-px bg-sidebar-border" />
      <div className="flex items-center gap-2.5">
        <span className="text-muted-foreground">{group}</span>
        <ChevronRight
          aria-hidden="true"
          className="size-3.5 text-muted-foreground"
        />
        <span>{label}</span>
      </div>
    </header>
  );
}

export function AppLayout() {
  const [active, setActive] = useState<ViewId>("home");

  return (
    <SidebarProvider>
      <AppSidebar active={active} onSelect={setActive} />
      <div className="flex min-w-0 flex-1 flex-col">
        <ViewHeader active={active} />
        <SidebarInset
          key={active}
          data-view={active}
          aria-label={views[active].label}
        />
      </div>
    </SidebarProvider>
  );
}
