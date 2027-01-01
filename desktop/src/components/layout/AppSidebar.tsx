// Based on shadcn/ui sidebar-07. See ../ui/LICENSE.
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  useSidebar,
} from "@/components/ui/sidebar";
import { groupItems, views, type ViewGroup, type ViewId } from "@/views";
import { useText } from "@/lib/language";
import github from "@lobehub/icons-static-svg/icons/github.svg";
import logo from "../../../src-tauri/icons/icon.png";

type NavigationProps = {
  active: ViewId;
  onSelect: (id: ViewId) => void;
  onGithub: () => void;
};

function NavigationGroup({
  group,
  active,
  onSelect,
  onGithub,
}: NavigationProps & { group: ViewGroup }) {
  const t = useText();
  const { open } = useSidebar();
  return (
    <SidebarMenu label={t[group]}>
      {groupItems(group).map((id) => {
        const { icon: Icon } = views[id];
        return (
          <li key={id}>
            <SidebarMenuButton
              label={t[id]}
              isActive={id === active}
              onClick={() => onSelect(id)}
            >
              <Icon />
            </SidebarMenuButton>
          </li>
        );
      })}
      {group === "System" && (
        <li>
          <SidebarMenuButton label="GitHub" isActive={false} onClick={onGithub}>
            <img
              src={github}
              alt=""
              draggable={false}
              className={
                open
                  ? "size-sidebar-icon dark:invert"
                  : "size-sidebar-icon-collapsed dark:invert"
              }
            />
          </SidebarMenuButton>
        </li>
      )}
    </SidebarMenu>
  );
}

export function AppSidebar(props: NavigationProps) {
  const { open } = useSidebar();
  const t = useText();
  const hasWindowControls = navigator.platform.startsWith("Mac");

  return (
    <Sidebar>
      {hasWindowControls && (
        <div
          aria-hidden="true"
          data-slot="window-controls-space"
          data-tauri-drag-region="deep"
          className="h-10 shrink-0"
        />
      )}
      <SidebarHeader>
        <span className="grid size-8 shrink-0 place-items-center rounded-[10px] bg-neutral-900 dark:bg-neutral-800">
          <img src={logo} alt="" draggable={false} className="size-6" />
        </span>
        {open && (
          <div className="grid gap-0.5 whitespace-nowrap leading-tight">
            <span className="text-body font-medium">Stata Bridge</span>
            <span className="text-caption">Desktop</span>
          </div>
        )}
      </SidebarHeader>
      <nav aria-label={t.main} className="flex min-h-0 flex-1 flex-col">
        <SidebarContent>
          <NavigationGroup group="Workspace" {...props} />
        </SidebarContent>
        <SidebarFooter>
          <NavigationGroup group="System" {...props} />
        </SidebarFooter>
      </nav>
    </Sidebar>
  );
}
