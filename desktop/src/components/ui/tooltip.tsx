// Adapted from shadcn/ui (base-nova). See LICENSE.
import { Tooltip as Primitive } from "@base-ui/react/tooltip";

export const TooltipProvider = Primitive.Provider;
export const Tooltip = Primitive.Root;
export const TooltipTrigger = Primitive.Trigger;

export function TooltipContent({
  children,
  side = "right",
}: Pick<Primitive.Positioner.Props, "side"> & { children: React.ReactNode }) {
  return (
    <Primitive.Portal>
      <Primitive.Positioner side={side} sideOffset={8} className="z-50">
        <Primitive.Popup
          data-slot="tooltip-content"
          role="tooltip"
          className="rounded-md bg-foreground px-2 py-1 text-caption text-background shadow-sm"
        >
          {children}
        </Primitive.Popup>
      </Primitive.Positioner>
    </Primitive.Portal>
  );
}
