<script setup lang="ts">
import type { HTMLAttributes } from 'vue'
import { computed } from 'vue'
import { cn } from '@shadcn/lib/utils'

export type DcStatus = 'neutral' | 'active' | 'success' | 'warning' | 'danger' | 'disabled'

type DcStatusAlias =
  | 'running'
  | 'loading'
  | 'error'
  | 'auth-required'
  | 'auth-error'
  | 'offline'
  | 'stopped'

type DcStatusInput = DcStatus | DcStatusAlias

interface Props {
  status: DcStatusInput
  label?: string
  showDot?: boolean
  pulse?: boolean
  size?: 'sm' | 'xs'
  class?: HTMLAttributes['class']
}

const props = withDefaults(defineProps<Props>(), {
  showDot: true,
  size: 'sm'
})

const normalize = (status: DcStatusInput): DcStatus => {
  switch (status) {
    case 'running':
      return 'success'
    case 'error':
    case 'auth-error':
      return 'danger'
    case 'auth-required':
      return 'warning'
    case 'loading':
      return 'active'
    case 'offline':
    case 'stopped':
      return 'neutral'
    default:
      return status
  }
}

const status = computed(() => normalize(props.status))

const pillClass = computed(() => {
  switch (status.value) {
    case 'success':
      return 'border-(--dc-notification-success-border) bg-(--dc-notification-success-bg) text-(--dc-notification-success-text)'
    case 'warning':
      return 'border-(--dc-notification-warning-border) bg-(--dc-notification-warning-bg) text-(--dc-notification-warning-text)'
    case 'danger':
      return 'border-(--dc-notification-error-border) bg-(--dc-notification-error-bg) text-destructive'
    case 'active':
      return 'border-primary/30 bg-primary/10 text-primary'
    case 'disabled':
      return 'border-border/60 bg-muted/40 text-muted-foreground'
    default:
      return 'border-border/60 bg-muted/35 text-muted-foreground'
  }
})
</script>

<template>
  <span
    :class="
      cn(
        'inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 whitespace-nowrap',
        size === 'sm' ? 'text-xs' : 'text-[11px]',
        pillClass,
        props.class
      )
    "
  >
    <span
      v-if="showDot"
      :class="cn('size-1.5 rounded-full bg-current', pulse && 'animate-pulse')"
    />
    <slot>{{ label }}</slot>
  </span>
</template>
