// Adapted from shadcn/ui (base-nova). See LICENSE.
import { Select as Primitive } from "@base-ui/react/select";
import { Check, ChevronDown } from "lucide-react";

export function Select<T extends string>({
  label,
  value,
  items,
  onChange,
}: {
  label: string;
  value: T;
  items: { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <Primitive.Root<T>
      items={items}
      value={value}
      onValueChange={(v) => {
        if (v !== null) onChange(v);
      }}
    >
      <Primitive.Trigger
        aria-label={label}
        className="inline-flex h-8 min-w-36 shrink-0 items-center justify-between gap-3 rounded-lg border border-sidebar-border bg-background px-3 text-label font-normal shadow-xs outline-none hover:bg-sidebar-hover focus-visible:ring-2 focus-visible:ring-sidebar-ring"
      >
        <Primitive.Value />
        <Primitive.Icon>
          <ChevronDown aria-hidden className="size-4 text-muted-foreground" />
        </Primitive.Icon>
      </Primitive.Trigger>
      <Primitive.Portal>
        <Primitive.Positioner
          alignItemWithTrigger={false}
          align="end"
          sideOffset={5}
          className="z-50"
        >
          <Primitive.Popup className="min-w-(--anchor-width) rounded-lg border border-sidebar-border bg-background p-1 text-label font-normal shadow-md">
            <Primitive.List>
              {items.map((item) => (
                <Primitive.Item
                  key={item.value}
                  value={item.value}
                  className="flex h-8 cursor-default items-center justify-between gap-4 rounded-md px-2 outline-none select-none data-highlighted:bg-sidebar-hover"
                >
                  <Primitive.ItemText>{item.label}</Primitive.ItemText>
                  <Primitive.ItemIndicator>
                    <Check aria-hidden className="size-4" />
                  </Primitive.ItemIndicator>
                </Primitive.Item>
              ))}
            </Primitive.List>
          </Primitive.Popup>
        </Primitive.Positioner>
      </Primitive.Portal>
    </Primitive.Root>
  );
}
