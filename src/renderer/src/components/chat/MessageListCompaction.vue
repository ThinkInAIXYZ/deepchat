<template>
  <div
    data-compaction-indicator="true"
    :data-compaction-status="isFailed ? 'failed' : (item.compactionStatus ?? 'compacted')"
    :data-compaction-boundary-reason="item.compactionBoundaryReason ?? undefined"
    class="flex min-w-0 flex-col gap-1.5 pl-11 pr-11 pt-4"
  >
    <button
      type="button"
      data-testid="compaction-trigger"
      class="inline-flex w-fit max-w-full min-w-0 min-h-7 items-center gap-2 rounded-sm py-1 text-left text-sm leading-5 text-foreground/60 select-none transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 motion-reduce:transition-none"
      :disabled="isCompacting"
      :aria-expanded="isCompacting ? undefined : expanded"
      :aria-controls="expanded ? detailsId : undefined"
      @click="expanded = !expanded"
    >
      <Icon
        :icon="
          isFailed
            ? 'lucide:circle-alert'
            : isCompacting
              ? 'lucide:loader-circle'
              : 'lucide:fold-vertical'
        "
        class="h-4 w-4 shrink-0"
        :class="{
          'text-destructive': isFailed,
          'animate-spin motion-reduce:animate-none': isCompacting
        }"
        aria-hidden="true"
      />
      <span class="min-w-0 truncate" :title="label">{{ label }}</span>
      <Icon
        v-if="!isCompacting"
        icon="lucide:chevron-right"
        class="h-3.5 w-3.5 shrink-0 transition-transform duration-[var(--dc-motion-fast)] ease-[var(--dc-ease-out-soft)] motion-reduce:transition-none"
        :class="expanded ? 'rotate-90' : 'rotate-0'"
        aria-hidden="true"
      />
    </button>
    <div
      v-if="expanded"
      :id="detailsId"
      data-testid="compaction-details"
      class="compaction-details ml-6 min-w-0 rounded-md border border-border px-3 py-2 text-xs leading-5"
    >
      <div
        v-if="isFailed"
        class="whitespace-pre-wrap break-words text-xs text-destructive dark:text-red-400"
      >
        {{ details }}
      </div>
      <MarkdownRenderer
        v-else
        :content="details"
        :message-id="item.id"
        :thread-id="item.conversationId"
        mode="minimal"
        :final="true"
        :smooth-streaming="false"
        :virtualize-nodes="!disableMarkdownVirtualization"
      />
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { Icon } from '@iconify/vue'
import { useI18n } from 'vue-i18n'
import MarkdownRenderer from '@/components/markdown/MarkdownRenderer.vue'
import type { MessageListItem } from '@/features/chat-page/model/displayMessage'

const props = defineProps<{
  item: MessageListItem
  detailsId: string
  disableMarkdownVirtualization: boolean
}>()
const expanded = defineModel<boolean>('expanded', { required: true })
const { t, te } = useI18n()
const isFailed = computed(
  () => props.item.compactionStatus === 'failed' || props.item.status === 'error'
)
const isCompacting = computed(() => !isFailed.value && props.item.compactionStatus === 'compacting')
const label = computed(() => {
  if (isFailed.value) return t('chat.compaction.failedTitle')
  if (isCompacting.value) return t('chat.compaction.compacting')
  if (props.item.compactionBoundaryReason === 'summary_unavailable') {
    return t('chat.compaction.compactedWithoutSummary')
  }
  if (props.item.compactionBoundaryReason === 'summary_rejected_larger') {
    return t('chat.compaction.compactedWithoutLargerSummary')
  }
  return t('chat.compaction.compacted')
})
const details = computed(() => {
  if (isFailed.value) {
    const detail = props.item.compactionError
    const error =
      (typeof detail === 'string' ? detail : '') || props.item.error || 'common.unknownError'
    return te(error) ? t(error) : error
  }
  const summary = props.item.compactionSummary
  if (typeof summary === 'string' && summary.trim()) return summary
  return props.item.compactionBoundaryReason ? label.value : t('common.noContent')
})
</script>

<style scoped>
@reference '../../assets/style.css';

.compaction-details :deep(.markstream-vue) {
  --ms-text-body: 0.75rem;
  --ms-leading-body: 1.5;
}

.compaction-details :deep(:is(h1, h2, h3, h4, h5, h6)) {
  @apply my-2 text-sm font-medium leading-5;
}

.compaction-details :deep(:is(p, ul, ol)) {
  @apply my-1.5;
}

.compaction-details :deep(li p) {
  @apply my-0;
}
</style>
