// Compact horizontal adaptation of shadcn/ui Field. See LICENSE.
import { useId, type ReactNode } from "react";
import type { LucideIcon } from "lucide-react";

export function FieldGroup({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <section aria-labelledby={id}>
      <h2 id={id} className="mb-3 text-heading compact:mb-2">
        {title}
      </h2>
      <div className="divide-y divide-sidebar-border rounded-xl border border-sidebar-border">
        {children}
      </div>
    </section>
  );
}

export function Field({
  icon: Icon,
  label,
  description,
  children,
}: {
  icon: LucideIcon;
  label: string;
  description: ReactNode;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <div
      role="group"
      aria-labelledby={id}
      data-slot="field"
      className="flex items-center gap-4 px-5 py-4 compact:py-2.5"
    >
      <div className="flex min-w-0 flex-1 items-start gap-3">
        <Icon
          aria-hidden
          className="mt-0.5 size-4 shrink-0 text-muted-foreground"
        />
        <div className="min-w-0">
          <div id={id} className="font-medium">
            {label}
          </div>
          <div className="mt-1 text-label font-normal text-muted-foreground">
            {description}
          </div>
        </div>
      </div>
      {children}
    </div>
  );
}
