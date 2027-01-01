import { useId, type ReactNode } from "react";

export function AgentCard({
  icon,
  name,
  action,
  children,
}: {
  icon: ReactNode;
  name: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  const title = useId();
  return (
    <section
      aria-labelledby={title}
      className="flex min-w-0 flex-col gap-2 rounded-xl border border-sidebar-border px-5 py-4 compact:px-4 compact:py-3"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 id={title} className="flex items-center gap-2.5 font-medium">
          <span
            aria-hidden
            className="flex size-6 shrink-0 items-center justify-center [&>img]:size-full"
          >
            {icon}
          </span>
          {name}
        </h2>
        {action}
      </div>
      {children}
    </section>
  );
}
