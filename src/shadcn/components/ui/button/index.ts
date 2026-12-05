import type { VariantProps } from "class-variance-authority"
import { cva } from "class-variance-authority"

export { default as Button } from "./Button.vue"

// The primitive and DcButton share visual states while preserving their respective size APIs.
export const buttonVariantClasses = {
  default: 'bg-primary text-primary-foreground shadow-(--dc-button-shadow) hover:bg-primary/90 active:bg-primary/80',
  destructive: 'bg-destructive text-destructive-foreground shadow-(--dc-button-shadow) hover:bg-destructive/90 active:bg-destructive/80',
  outline: 'border border-input bg-background shadow-(--dc-button-shadow) hover:bg-accent hover:text-accent-foreground active:bg-sidebar-accent',
  secondary: 'bg-secondary text-secondary-foreground hover:bg-accent active:bg-sidebar-accent',
  ghost: 'hover:bg-accent hover:text-accent-foreground active:bg-sidebar-accent',
  link: 'text-primary underline-offset-4 hover:underline focus-visible:underline'
}

export const buttonVariants = cva(
  "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium transition-colors disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg:not([class*='size-'])]:size-4 shrink-0 [&_svg]:shrink-0 outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring aria-invalid:ring-destructive/20 dark:aria-invalid:ring-destructive/40 aria-invalid:border-destructive",
  {
    variants: {
      variant: buttonVariantClasses,
      size: {
        "default": "h-9 px-4 py-2 has-[>svg]:px-3",
        "sm": "h-8 rounded-md gap-1.5 px-3 has-[>svg]:px-2.5",
        "lg": "h-10 rounded-md px-6 has-[>svg]:px-4",
        "icon": "size-9",
        "icon-sm": "size-8",
        "icon-lg": "size-10",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  },
)

export type ButtonVariants = VariantProps<typeof buttonVariants>
