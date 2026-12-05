<script setup lang="ts">
import type { HTMLAttributes } from "vue"
import { cn } from '@shadcn/lib/utils'

const props = defineProps<{
  class?: HTMLAttributes["class"]
}>()
</script>

<template>
  <tr
    data-slot="table-row"
    :class="cn('hover:bg-accent data-[state=selected]:bg-sidebar-accent border-b transition-colors', props.class)"
  >
    <slot />
  </tr>
</template>
