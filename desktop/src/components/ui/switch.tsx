// Adapted from shadcn/ui (base-nova). See LICENSE.
import { Switch as Primitive } from "@base-ui/react/switch";

export function Switch(props: Primitive.Root.Props) {
  return (
    <Primitive.Root
      data-slot="switch"
      className="relative inline-flex h-5 w-9 shrink-0 items-center rounded-full bg-neutral-300 p-0.5 outline-none transition-colors after:absolute after:-inset-2 focus-visible:ring-2 focus-visible:ring-sidebar-ring focus-visible:ring-offset-2 data-checked:bg-foreground dark:bg-neutral-600 dark:data-checked:bg-foreground"
      {...props}
    >
      <Primitive.Thumb className="block size-4 rounded-full bg-white shadow-sm transition-transform data-checked:translate-x-4 motion-reduce:transition-none dark:data-checked:bg-neutral-900" />
    </Primitive.Root>
  );
}
