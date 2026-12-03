<script setup lang="ts">
import type { HTMLAttributes } from "vue"
import { cn } from '@shadcn/lib/utils'

const props = defineProps<{
  class?: HTMLAttributes["class"]
}>()
</script>

<template>
  <kbd
    :class="cn(
      'bg-muted text-muted-foreground pointer-events-none inline-flex h-5 w-fit min-w-5 items-center justify-center gap-1 rounded-sm border border-border px-1 font-mono text-xs font-medium select-none',
      '[&_svg:not([class*=\'size-\'])]:size-3',
      '[[data-slot=tooltip-content]_&]:border-primary-foreground/30 [[data-slot=tooltip-content]_&]:bg-primary-foreground/10 [[data-slot=tooltip-content]_&]:text-primary-foreground',
      props.class,
    )"
  >
    <slot />
  </kbd>
</template>
