<script setup lang="ts">
import { computed } from 'vue'
import { DcButton } from '@dc-ui/components/button'
import { Spinner } from '@shadcn/components/ui/spinner'
import { Icon } from '@iconify/vue'
import { useI18n } from 'vue-i18n'
import { DcCopyButton } from '@dc-ui/components'

interface Props {
  content: string
  loading?: boolean
  title?: string
  readonly?: boolean
}

const props = defineProps<Props>()

interface Emits {
  (e: 'copy'): void
  (e: 'format'): void
}

defineEmits<Emits>()

const { t } = useI18n()

const isJsonContent = computed(() => {
  if (!props.content) return false
  try {
    JSON.parse(props.content)
    return true
  } catch (e) {
    return false
  }
})

const jsonParts = computed(() => {
  if (!isJsonContent.value || !props.content) return []

  try {
    const formattedJson = JSON.stringify(JSON.parse(props.content), null, 2)

    const parts: Array<{ type: string; content: string }> = []

    const regex = /"([^"]+)":|"([^"]+)"|-?\d+\.?\d*|true|false|null|[[\]{}:,]/g
    let match
    let lastIndex = 0

    while ((match = regex.exec(formattedJson)) !== null) {
      if (match.index > lastIndex) {
        parts.push({
          type: 'whitespace',
          content: formattedJson.substring(lastIndex, match.index)
        })
      }

      const value = match[0]

      if (value.endsWith(':')) {
        parts.push({ type: 'key', content: value })
      } else if (value.startsWith('"')) {
        parts.push({ type: 'string', content: value })
      } else if (/^-?\d+\.?\d*$/.test(value)) {
        parts.push({ type: 'number', content: value })
      } else if (value === 'true' || value === 'false') {
        parts.push({ type: 'boolean', content: value })
      } else if (value === 'null') {
        parts.push({ type: 'null', content: value })
      } else if (/^[[\]{}:,]$/.test(value)) {
        parts.push({ type: 'bracket', content: value })
      } else {
        parts.push({ type: 'other', content: value })
      }

      lastIndex = regex.lastIndex
    }

    if (lastIndex < formattedJson.length) {
      parts.push({
        type: 'whitespace',
        content: formattedJson.substring(lastIndex)
      })
    }

    return parts
  } catch (e) {
    return [{ type: 'text', content: props.content }]
  }
})

const getJsonPartClass = (type: string): string => {
  switch (type) {
    case 'key':
      return 'json-key'
    case 'string':
      return 'json-string'
    case 'number':
      return 'json-number'
    case 'boolean':
      return 'json-boolean'
    case 'null':
      return 'json-null'
    case 'bracket':
      return 'json-bracket'
    default:
      return ''
  }
}
</script>

<template>
  <div class="w-full">
    <div v-if="title || !readonly" class="flex items-center justify-between mb-3">
      <h4 v-if="title" class="text-sm font-medium text-foreground">{{ title }}</h4>
      <div v-if="!readonly" class="flex space-x-2">
        <DcButton
          v-if="isJsonContent"
          variant="ghost"
          size="sm"
          class="h-7 text-xs"
          @click="$emit('format')"
        >
          <Icon icon="lucide:align-left" class="mr-1 h-3 w-3" />
          {{ t('common.format') }}
        </DcButton>
        <DcCopyButton
          variant="ghost"
          size="sm"
          class="h-7 text-xs"
          :copy-text="props.content"
          :label="t('common.copy')"
        />
      </div>
    </div>

    <div class="relative border border-border/50 rounded-lg overflow-hidden bg-muted/20">
      <div v-if="loading" class="flex items-center justify-center py-8">
        <Spinner class="size-6 text-muted-foreground" />
      </div>

      <div v-else-if="!content" class="flex items-center justify-center py-8 text-muted-foreground">
        <div class="text-center">
          <Icon icon="lucide:file-text" class="h-8 w-8 mx-auto mb-2 opacity-50" />
          <p class="text-sm">{{ t('common.noContent') }}</p>
        </div>
      </div>

      <div v-else class="max-h-96 overflow-auto">
        <div v-if="isJsonContent" class="json-viewer p-4">
          <span
            v-for="(part, index) in jsonParts"
            :key="index"
            :class="getJsonPartClass(part.type)"
            >{{ part.content }}</span
          >
        </div>

        <pre v-else class="text-content p-4 whitespace-pre-wrap break-words text-sm font-mono">{{
          content
        }}</pre>
      </div>
    </div>
  </div>
</template>

<style scoped>
.json-viewer {
  font-family: var(--dc-code-font-family);
  line-height: 1.6;
  font-size: 13px;
  white-space: pre;
  background: transparent;
}

.text-content {
  font-family: var(--dc-code-font-family);
  line-height: 1.6;
  color: var(--foreground);
  background: transparent;
}

.json-key {
  color: hsl(var(--primary));
  font-weight: 600;
}

.json-string {
  color: hsl(142, 76%, 36%);
}

.json-number {
  color: hsl(39, 100%, 50%);
}

.json-boolean {
  color: hsl(221, 83%, 53%);
  font-weight: 600;
}

.json-null {
  color: hsl(var(--destructive));
  font-style: italic;
  font-weight: 600;
}

.json-bracket {
  color: var(--foreground);
  font-weight: 600;
}

.dark .json-string {
  color: hsl(142, 52%, 52%);
}

.dark .json-number {
  color: hsl(39, 80%, 60%);
}

.dark .json-boolean {
  color: hsl(221, 68%, 68%);
}
</style>
