<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import type { FloatingWidgetSessionItem } from '@shared/types/floating-widget'
import AgentAvatar from '@/components/icons/AgentAvatar.vue'

defineProps<{
  session: FloatingWidgetSessionItem
  theme: 'dark' | 'light'
}>()

const emit = defineEmits<{
  select: [sessionId: string]
}>()

const { t } = useI18n()
const statusKeys = {
  in_progress: 'chat.floatingWidget.status.inProgress',
  error: 'chat.floatingWidget.status.error',
  done: 'chat.floatingWidget.status.done'
} as const
</script>

<template>
  <button
    type="button"
    data-no-drag
    class="flex min-h-10 w-full items-center gap-3 rounded-md border border-border bg-card px-3 py-2 text-start text-foreground hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
    @click="emit('select', session.id)"
  >
    <AgentAvatar
      :agent="session.agent"
      :theme="theme"
      class-name="h-5 w-5"
      fallback-class-name="rounded-md"
    />
    <span class="min-w-0 flex-1 truncate text-[13px] font-medium" :title="session.title">
      {{ session.title || t('chat.floatingWidget.untitled') }}
    </span>
    <span
      class="shrink-0 text-[11px]"
      :class="session.status === 'error' ? 'text-destructive' : 'text-muted-foreground'"
    >
      {{ t(statusKeys[session.status]) }}
    </span>
  </button>
</template>
