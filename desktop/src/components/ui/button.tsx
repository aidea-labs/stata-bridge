// Adapted from shadcn/ui (base-nova). See LICENSE.
import { Button as Primitive } from "@base-ui/react/button";
import { cn } from "@/lib/utils";

export function Button({
  className,
  variant = "outline",
  ...props
}: Omit<Primitive.Props, "className"> & {
  variant?: "outline" | "ghost" | "primary";
  className?: string;
}) {
  return (
    <Primitive
      data-slot="button"
      className={cn(
        "inline-flex h-8 shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg px-3 text-label transition-colors focus-visible:ring-2 focus-visible:ring-sidebar-ring focus-visible:outline-none disabled:opacity-50 [&_svg]:size-4",
        variant === "primary"
          ? "bg-foreground text-background hover:opacity-85"
          : variant === "ghost"
            ? "text-muted-foreground hover:bg-sidebar-hover hover:text-foreground"
            : "border border-sidebar-border bg-background shadow-xs hover:bg-sidebar-hover",
        className,
      )}
      {...props}
    />
  );
}
