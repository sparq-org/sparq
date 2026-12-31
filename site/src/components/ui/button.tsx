import * as React from "react";
import { Slot } from "radix-ui";
import { cva, type VariantProps } from "class-variance-authority";

import { cn } from "@/lib/utils";

// Compact sizing + tinted (not solid) destructive + active nudge — copied from
// solid-pod-manager's Button conventions.
//
// [OPUS-4.8] sq-vw3ax — bolder spec from the synced design-system card
// (sparq-design-system/components/button.html) + the mockup .btn-primary glow. Additive
// only, NO API break: the focus ring gains a 2px background offset (crisper halo, matches
// the card), and the `default` (primary) variant carries a soft teal elevation glow that
// lifts on hover — the brand statement the bold direction asks for. All other variants and
// every existing call site are unchanged.
const buttonVariants = cva(
  "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-lg text-sm font-medium transition-all outline-none focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-offset-2 focus-visible:ring-offset-background active:translate-y-px disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg:not([class*='size-'])]:size-4 shrink-0",
  {
    variants: {
      variant: {
        default:
          "bg-primary text-primary-foreground hover:bg-primary/90 shadow-[var(--elevation-glow)] hover:shadow-[0_14px_38px_-8px_var(--teal-glow)]",
        destructive:
          "bg-destructive/10 text-destructive hover:bg-destructive/20",
        outline:
          "border bg-background hover:bg-accent hover:text-accent-foreground",
        secondary: "bg-secondary text-secondary-foreground hover:bg-secondary/80",
        ghost: "hover:bg-accent hover:text-accent-foreground",
        link: "text-primary underline-offset-4 hover:underline",
      },
      size: {
        default: "h-8 px-3.5 py-2 has-[>svg]:px-3",
        sm: "h-7 rounded-md px-2.5 text-xs",
        lg: "h-10 rounded-lg px-6",
        icon: "size-8",
      },
      // For a label that is as wide as a phone: it breaks into lines instead of widening the page.
      wrap: { true: "h-auto max-w-full py-1 whitespace-normal [&_svg]:shrink-0" },
    },
    compoundVariants: [
      { wrap: true, size: "default", className: "min-h-8" },
      { wrap: true, size: "sm", className: "min-h-7" },
      { wrap: true, size: "lg", className: "min-h-10" },
    ],
    defaultVariants: { variant: "default", size: "default" },
  },
);

function Button({
  className,
  variant,
  size,
  wrap,
  asChild = false,
  ...props
}: React.ComponentProps<"button"> &
  VariantProps<typeof buttonVariants> & { asChild?: boolean }) {
  const Comp = asChild ? Slot.Root : "button";
  return (
    <Comp
      data-slot="button"
      className={cn(buttonVariants({ variant, size, wrap, className }))}
      {...props}
    />
  );
}

export { Button, buttonVariants };
