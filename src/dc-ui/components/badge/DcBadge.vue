<script setup lang="ts">
import type { HTMLAttributes } from 'vue'
import { Badge, type BadgeVariants } from '@shadcn/components/ui/badge'
import { cn } from '@shadcn/lib/utils'

type DcBadgeVariant =
  | BadgeVariants['variant']
  | 'success'
  | 'warning'
  | 'danger'
  | 'active'
  | 'neutral'

interface Props {
  variant?: DcBadgeVariant
  class?: HTMLAttributes['class']
}

const props = withDefaults(defineProps<Props>(), {
  variant: 'default'
})

const semanticClass = (variant: DcBadgeVariant): string => {
  switch (variant) {
    case 'success':
      return 'border-(--dc-notification-success-border) bg-(--dc-notification-success-bg) text-(--dc-notification-success-text)'
    case 'warning':
      return 'border-(--dc-notification-warning-border) bg-(--dc-notification-warning-bg) text-(--dc-notification-warning-text)'
    case 'danger':
      return 'border-(--dc-notification-error-border) bg-(--dc-notification-error-bg) text-destructive'
    case 'active':
      return 'border-primary/30 bg-primary/10 text-primary'
    case 'neutral':
      return 'border-border/60 bg-muted/35 text-muted-foreground'
    default:
      return ''
  }
}
</script>

<template>
  <Badge
    :variant="variant as BadgeVariants['variant']"
    :class="cn(semanticClass(variant), props.class)"
  >
    <slot />
  </Badge>
</template>
