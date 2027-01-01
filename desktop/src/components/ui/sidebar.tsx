// Desktop adaptation of shadcn/ui's base-nova Sidebar. See LICENSE.
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useState,
  type ComponentProps,
  type ReactNode,
} from "react";
import { PanelLeft } from "lucide-react";
import { useText } from "@/lib/language";
import { cn } from "@/lib/utils";
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from "./tooltip";

const storageKey = "stata-bridge.sidebar.collapsed";

const SidebarContext = createContext<{
  open: boolean;
  toggleSidebar: () => void;
} | null>(null);

export function useSidebar() {
  const context = useContext(SidebarContext);
  if (!context) throw new Error("SidebarProvider is missing");
  return context;
}

function readOpenState() {
  try {
    return localStorage.getItem(storageKey) !== "true";
  } catch {
    return true;
  }
}

export function SidebarProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(readOpenState);
  const toggleSidebar = useCallback(() => setOpen((value) => !value), []);

  useEffect(() => {
    try {
      localStorage.setItem(storageKey, String(!open));
    } catch {
      // Navigation still works when the webview cannot save preferences.
    }
  }, [open]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (
        event.defaultPrevented ||
        event.repeat ||
        event.isComposing ||
        event.key.toLowerCase() !== "b" ||
        !(event.metaKey || event.ctrlKey) ||
        event.shiftKey ||
        event.altKey ||
        (event.target instanceof HTMLElement &&
          (event.target.isContentEditable ||
            event.target.closest("input, textarea, select")))
      )
        return;

      event.preventDefault();
      toggleSidebar();
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [toggleSidebar]);

  return (
    <SidebarContext.Provider value={{ open, toggleSidebar }}>
      <TooltipProvider delay={350}>
        <div
          data-slot="sidebar-wrapper"
          className="flex h-dvh w-full overflow-hidden"
        >
          {children}
        </div>
      </TooltipProvider>
    </SidebarContext.Provider>
  );
}

const widthKey = "stata-bridge.sidebar.width";
const defaultWidth = 256;
const minWidth = 192;
const maxWidth = 400;
const minContentWidth = 512;

function availableWidth() {
  return Math.max(
    minWidth,
    Math.min(maxWidth, window.innerWidth - minContentWidth),
  );
}

function readWidth() {
  try {
    const saved = Number(localStorage.getItem(widthKey));
    if (Number.isInteger(saved) && saved >= minWidth && saved <= maxWidth)
      return saved;
  } catch {
    // The width can still be changed for this session.
  }
  return defaultWidth;
}

type Drag = { pointerId: number; offset: number; width: number };

export function Sidebar({ children }: { children: ReactNode }) {
  const { open } = useSidebar();
  const t = useText();
  const [preferred, setPreferred] = useState(readWidth);
  const [limit, setLimit] = useState(availableWidth);
  const [drag, setDrag] = useState<Drag | null>(null);
  const width = Math.min(drag?.width ?? preferred, limit);

  useEffect(() => {
    const resize = () => setLimit(availableWidth());
    const cancel = () => setDrag(null);
    window.addEventListener("resize", resize);
    window.addEventListener("blur", cancel);
    return () => {
      window.removeEventListener("resize", resize);
      window.removeEventListener("blur", cancel);
    };
  }, []);
  useEffect(() => {
    if (!open) setDrag(null);
  }, [open]);

  function clamp(value: number) {
    return Math.max(minWidth, Math.min(limit, Math.round(value)));
  }
  function save(value: number) {
    const next = clamp(value);
    setPreferred(next);
    try {
      localStorage.setItem(widthKey, String(next));
    } catch {
      // Storage may be disabled in the webview.
    }
  }

  return (
    <>
      <aside
        id="app-sidebar"
        data-slot="sidebar"
        data-state={open ? "expanded" : "collapsed"}
        style={{ width: open ? width : undefined }}
        className={cn(
          "group/sidebar relative flex w-(--sidebar-width-icon) shrink-0 flex-col overflow-hidden bg-sidebar px-2 pb-2 text-sidebar-foreground select-none",
          "after:absolute after:inset-y-0 after:right-0 after:w-px after:bg-sidebar-border",
          !drag &&
            "transition-[width] duration-(--sidebar-motion) ease-out motion-reduce:transition-none",
        )}
      >
        {children}
      </aside>
      {open && (
        <div
          role="separator"
          aria-label={t.resizeSidebar}
          aria-orientation="vertical"
          aria-controls="app-sidebar"
          aria-valuemin={minWidth}
          aria-valuemax={limit}
          aria-valuenow={width}
          title={t.resizeHint}
          tabIndex={0}
          data-tauri-drag-region="false"
          className={cn(
            "relative z-10 -mx-1.5 w-3 shrink-0 cursor-col-resize touch-none select-none outline-none",
            "after:absolute after:inset-y-0 after:left-1/2 after:w-0.5 after:-translate-x-1/2",
            "hover:after:bg-sidebar-ring/60 focus-visible:after:bg-sidebar-ring",
            drag && "after:bg-sidebar-ring",
          )}
          onPointerDown={(event) => {
            if (event.button !== 0 || !event.isPrimary) return;
            event.preventDefault();
            event.currentTarget.setPointerCapture(event.pointerId);
            setDrag({
              pointerId: event.pointerId,
              offset: event.clientX - width,
              width,
            });
          }}
          onPointerMove={(event) => {
            if (drag?.pointerId === event.pointerId) {
              setDrag({ ...drag, width: clamp(event.clientX - drag.offset) });
            }
          }}
          onPointerUp={(event) => {
            if (drag?.pointerId !== event.pointerId) return;
            const released = clamp(event.clientX - drag.offset);
            if (released !== Math.min(preferred, limit)) save(released);
            setDrag(null);
          }}
          onLostPointerCapture={() => setDrag(null)}
          onPointerCancel={() => setDrag(null)}
          onDoubleClick={() => save(defaultWidth)}
          onKeyDown={(event) => {
            const step = event.shiftKey ? 32 : 8;
            switch (event.key) {
              case "ArrowLeft":
                save(width - step);
                break;
              case "ArrowRight":
                save(width + step);
                break;
              case "Home":
                save(minWidth);
                break;
              case "End":
                save(limit);
                break;
              case "Enter":
                save(defaultWidth);
                break;
              default:
                return;
            }
            event.preventDefault();
          }}
        />
      )}
    </>
  );
}

export function SidebarHeader({ children }: { children: ReactNode }) {
  return (
    <div
      data-slot="sidebar-header"
      data-tauri-drag-region="deep"
      className="flex h-titlebar shrink-0 items-center gap-2 overflow-hidden px-2 transition-[padding] duration-(--sidebar-motion) ease-out group-data-[state=collapsed]/sidebar:px-4 motion-reduce:transition-none"
    >
      {children}
    </div>
  );
}

export function SidebarContent({ children }: { children: ReactNode }) {
  return (
    <div
      data-slot="sidebar-content"
      className="min-h-0 flex-1 overflow-y-auto pt-2"
    >
      {children}
    </div>
  );
}

export function SidebarFooter({ children }: { children: ReactNode }) {
  return (
    <div data-slot="sidebar-footer" className="shrink-0 py-2">
      {children}
    </div>
  );
}

export function SidebarInset(props: ComponentProps<"main">) {
  return (
    <main
      data-slot="sidebar-inset"
      className="min-w-0 flex-1 overflow-auto bg-background"
      {...props}
    />
  );
}

export function SidebarMenu({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <div className="mx-0 transition-[margin] duration-(--sidebar-motion) ease-out group-data-[state=collapsed]/sidebar:mx-2 motion-reduce:transition-none">
      <div
        aria-hidden="true"
        className="flex h-8 items-center overflow-hidden px-2 text-caption font-medium text-muted-foreground group-data-[state=collapsed]/sidebar:invisible"
      >
        {label}
      </div>
      <ul
        aria-label={label}
        data-slot="sidebar-menu"
        className="flex flex-col gap-1 text-body"
      >
        {children}
      </ul>
    </div>
  );
}

const control =
  "flex shrink-0 items-center rounded-control transition-colors " +
  "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-sidebar-ring " +
  "motion-reduce:transition-none [&_svg]:shrink-0";

export function SidebarTrigger() {
  const { open, toggleSidebar } = useSidebar();
  const t = useText();
  const label = open ? t.collapse : t.expand;

  return (
    <Tooltip>
      <TooltipTrigger
        type="button"
        data-slot="sidebar-trigger"
        data-tauri-drag-region="false"
        aria-label={label}
        aria-controls="app-sidebar"
        aria-expanded={open}
        aria-keyshortcuts="Meta+B Control+B"
        onClick={toggleSidebar}
        className={cn(
          control,
          "size-7 justify-center hover:bg-sidebar-hover [&_svg]:size-sidebar-icon",
        )}
      >
        <PanelLeft aria-hidden="true" />
      </TooltipTrigger>
      <TooltipContent side="bottom">{label}</TooltipContent>
    </Tooltip>
  );
}

export function SidebarMenuButton({
  label,
  isActive,
  onClick,
  children,
}: {
  label: string;
  isActive: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  const { open } = useSidebar();
  return (
    <Tooltip disabled={open}>
      <TooltipTrigger
        type="button"
        data-slot="sidebar-menu-button"
        aria-current={isActive ? "page" : undefined}
        aria-label={label}
        onClick={onClick}
        className={cn(
          control,
          "w-full gap-2 overflow-hidden whitespace-nowrap",
          open
            ? "h-8 px-2 [&_svg]:size-sidebar-icon"
            : "h-12 rounded-xl px-3 [&_svg]:size-sidebar-icon-collapsed",
          isActive
            ? "bg-sidebar-accent font-medium text-sidebar-accent-foreground"
            : "hover:bg-sidebar-hover",
        )}
      >
        <span aria-hidden="true" className="shrink-0">
          {children}
        </span>
        <span className="truncate group-data-[state=collapsed]/sidebar:hidden">
          {label}
        </span>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}
