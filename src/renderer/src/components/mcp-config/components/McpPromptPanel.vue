<script setup lang="ts">
import { nextTick, useId, ref, computed, watch } from 'vue'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { DcEmpty } from '@dc-ui/components/empty'
import { DcSheetPanel } from '@dc-ui/components/sheet-panel'
import { Spinner } from '@shadcn/components/ui/spinner'
import { DcBadge } from '@dc-ui/components/badge'
import { ScrollArea } from '@shadcn/components/ui/scroll-area'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@shadcn/components/ui/select'
import { useMcpStore } from '@/stores/mcp'
import { useI18n } from 'vue-i18n'
import McpJsonViewer from './McpJsonViewer.vue'
import type { PromptListEntry } from '@shared/types/mcp'

interface Props {
  serverName?: string
}

const props = defineProps<Props>()
const open = defineModel<boolean>('open')

const mcpStore = useMcpStore()
const { t } = useI18n()

const selectedPrompt = ref<string>('')
const promptResult = ref<string | null>(null)
const promptParams = ref<string>('{}')
const promptLoading = ref(false)
const jsonPromptError = ref(false)
const isParametersExpanded = ref(false)
const resultRegion = ref<HTMLElement | null>(null)
const inputErrorId = useId()

const serverPrompts = computed(() => {
  if (props.serverName) {
    return mcpStore.prompts.filter((prompt) => prompt.client.name === props.serverName)
  }
  return mcpStore.prompts
})

watch(open, (newOpen) => {
  if (newOpen) {
    selectedPrompt.value = ''
    promptResult.value = null
    promptParams.value = '{}'
    isParametersExpanded.value = false
  }
})

watch(selectedPrompt, () => {
  promptParams.value = defaultPromptParams.value
  promptResult.value = null
  isParametersExpanded.value = false
})

const validatePromptJson = (input: string): boolean => {
  try {
    JSON.parse(input)
    jsonPromptError.value = false
    return true
  } catch (e) {
    jsonPromptError.value = true
    return false
  }
}

const selectPrompt = (prompt: PromptListEntry) => {
  selectedPrompt.value = prompt.name
}

const callPrompt = async (prompt: PromptListEntry) => {
  if (!prompt) return
  if (!validatePromptJson(promptParams.value)) return

  const opener = document.activeElement
  try {
    promptLoading.value = true
    const params = JSON.parse(promptParams.value)
    const result = await mcpStore.getPrompt(prompt, params)

    if (selectedPrompt.value !== prompt.name) return
    if (result && typeof result === 'object') {
      const typedResult = result as Record<string, unknown>
      if ('messages' in typedResult) {
        promptResult.value = JSON.stringify(typedResult.messages, null, 2)
      } else {
        promptResult.value = JSON.stringify(typedResult, null, 2)
      }
    } else {
      promptResult.value = typeof result === 'string' ? result : JSON.stringify(result, null, 2)
    }
  } catch (error) {
    console.error('调用Prompt失败:', error)
    if (selectedPrompt.value === prompt.name) {
      promptResult.value = `${t('mcp.errors.getPromptFailed')}: ${error}`
    }
  } finally {
    promptLoading.value = false
    await nextTick()
    if (
      open.value &&
      selectedPrompt.value === prompt.name &&
      (document.activeElement === document.body || document.activeElement === opener)
    ) {
      resultRegion.value?.focus()
    }
  }
}

const formatJson = (input: string): string => {
  try {
    const obj = JSON.parse(input)
    return JSON.stringify(obj, null, 2)
  } catch (e) {
    return input
  }
}

const formatPromptParams = () => {
  promptParams.value = formatJson(promptParams.value)
}

const selectedPromptObj = computed(() => {
  return serverPrompts.value.find((p) => p.name === selectedPrompt.value)
})

const defaultPromptParams = computed(() => {
  if (!selectedPromptObj.value) return '{}'

  const promptArgs = selectedPromptObj.value.arguments || {}

  if (Array.isArray(promptArgs)) {
    const argsObject = promptArgs.reduce(
      (acc, arg) => {
        acc[arg.name] = ''
        return acc
      },
      {} as Record<string, string>
    )
    return JSON.stringify(argsObject, null, 2)
  }

  return JSON.stringify(promptArgs, null, 2)
})

const promptArgsDescription = computed(() => {
  if (!selectedPromptObj.value) return []
  const promptArgs = selectedPromptObj.value.arguments || {}

  if (Array.isArray(promptArgs)) {
    return promptArgs.map((arg) => ({
      name: arg.name,
      description: arg.description || '',
      required: arg.required || false
    }))
  }

  return []
})
</script>

<template>
  <DcSheetPanel
    v-model:open="open"
    :title="`${t('settings.mcp.tabs.prompts')}: ${props.serverName ?? 'MCP'}`"
    :description="t('mcp.prompts.dialogDescription')"
    icon="lucide:message-square-text"
    width-class="w-4/5 min-w-[80vw] max-w-[80vw]"
    :scroll-body="false"
  >
    <div class="flex flex-col flex-1 overflow-hidden">
      <p role="status" aria-atomic="true" class="sr-only">
        {{
          promptLoading
            ? t('mcp.prompts.runningPrompt')
            : promptResult !== null
              ? t('mcp.prompts.resultTitle')
              : ''
        }}
      </p>
      <div class="shrink-0 px-4 py-4 lg:hidden">
        <Select v-model="selectedPrompt">
          <SelectTrigger class="w-full" :aria-label="t('settings.mcp.tabs.prompts')">
            <SelectValue :placeholder="t('mcp.prompts.selectPrompt')" />
          </SelectTrigger>
          <SelectContent>
            <SelectItem v-for="prompt in serverPrompts" :key="prompt.name" :value="prompt.name">
              {{ prompt.name }}
            </SelectItem>
          </SelectContent>
        </Select>
      </div>

      <div class="flex-1 flex overflow-hidden min-h-0">
        <div class="hidden lg:flex lg:w-1/3 lg:border-r lg:flex-col">
          <ScrollArea class="flex-1 min-h-0">
            <div v-if="mcpStore.toolsLoading" class="flex justify-center py-8">
              <Spinner class="size-6 text-muted-foreground" />
            </div>

            <DcEmpty
              v-else-if="serverPrompts.length === 0"
              icon="lucide:message-square"
              :title="t('mcp.prompts.noPromptsAvailable')"
              class="border-0 py-8"
            />

            <div v-else class="p-2 space-y-1">
              <DcButton
                v-for="prompt in serverPrompts"
                :key="prompt.name"
                variant="ghost"
                class="w-full justify-start h-auto p-3 text-left"
                :class="{
                  'bg-accent text-accent-foreground': selectedPrompt === prompt.name
                }"
                :aria-pressed="selectedPrompt === prompt.name"
                @click="selectPrompt(prompt)"
              >
                <div class="flex items-start space-x-2 w-full">
                  <Icon
                    icon="lucide:message-square-text"
                    class="h-4 w-4 text-primary mt-0.5 shrink-0"
                  />
                  <div class="flex-1 min-w-0">
                    <div class="font-medium text-sm truncate">{{ prompt.name }}</div>
                  </div>
                </div>
              </DcButton>
            </div>
          </ScrollArea>
        </div>

        <div class="flex-1 flex flex-col overflow-hidden lg:w-2/3 min-h-0">
          <div v-if="!selectedPromptObj" class="flex items-center justify-center h-full">
            <div class="text-center">
              <div
                class="mx-auto w-12 h-12 bg-muted/30 rounded-full flex items-center justify-center mb-3"
              >
                <Icon icon="lucide:mouse-pointer-click" class="h-5 w-5 text-muted-foreground" />
              </div>
              <h3 class="text-base font-medium text-foreground mb-2">
                {{ t('mcp.prompts.selectPrompt') }}
              </h3>
            </div>
          </div>

          <div v-else class="h-full flex flex-col overflow-hidden min-h-0">
            <ScrollArea class="flex-1 min-h-0">
              <div class="px-4 py-4 space-y-4 pb-8">
                <div>
                  <div class="flex items-center space-x-2 mb-2">
                    <Icon icon="lucide:message-square-text" class="h-5 w-5 text-primary" />
                    <h2 class="text-lg font-semibold">
                      {{ selectedPromptObj.name }}
                    </h2>
                  </div>
                  <p class="text-sm text-secondary-foreground">
                    {{ selectedPromptObj.description || t('mcp.prompts.noDescription') }}
                  </p>
                </div>

                <div v-if="promptArgsDescription.length > 0" class="border rounded-lg">
                  <DcButton
                    variant="ghost"
                    class="w-full justify-between p-3 h-auto"
                    :aria-expanded="isParametersExpanded"
                    @click="isParametersExpanded = !isParametersExpanded"
                  >
                    <span class="font-medium"
                      >{{ t('mcp.prompts.parameters') }} ({{ promptArgsDescription.length }})</span
                    >
                    <Icon
                      :icon="isParametersExpanded ? 'lucide:chevron-up' : 'lucide:chevron-down'"
                      class="h-4 w-4"
                    />
                  </DcButton>
                  <div v-if="isParametersExpanded" class="px-3 pb-3 space-y-2">
                    <div
                      v-for="arg in promptArgsDescription"
                      :key="arg.name"
                      class="p-2 bg-muted/30 rounded-md border border-border/30"
                    >
                      <div class="flex items-center space-x-1 mb-1">
                        <code class="text-xs font-mono font-medium text-foreground">{{
                          arg.name
                        }}</code>
                        <DcBadge
                          v-if="arg.required"
                          variant="destructive"
                          class="text-xs px-1 py-0"
                        >
                          {{ t('mcp.prompts.required') }}
                        </DcBadge>
                      </div>
                      <p v-if="arg.description" class="text-xs text-muted-foreground">
                        {{ arg.description }}
                      </p>
                    </div>
                  </div>
                </div>

                <div class="space-y-3">
                  <div class="flex items-center justify-between">
                    <h3 class="text-sm font-medium text-foreground">
                      {{ t('mcp.prompts.input') }}
                    </h3>
                    <div class="flex space-x-2">
                      <DcButton
                        variant="ghost"
                        size="sm"
                        class="h-6 px-2 text-xs"
                        icon="lucide:refresh-cw"
                        @click="promptParams = defaultPromptParams"
                      >
                        {{ t('mcp.prompts.resetToDefault') }}
                      </DcButton>
                      <DcButton
                        variant="ghost"
                        size="sm"
                        class="h-6 px-2 text-xs"
                        icon="lucide:align-left"
                        @click="formatPromptParams"
                      >
                        {{ t('common.format') }}
                      </DcButton>
                    </div>
                  </div>

                  <div class="relative">
                    <textarea
                      v-model="promptParams"
                      class="flex h-32 w-full rounded-md border border-input bg-background px-3 py-2 text-sm font-mono transition-colors file:border-0 file:bg-transparent file:text-sm file:font-medium placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 disabled:cursor-not-allowed disabled:opacity-50"
                      :class="{ 'border-destructive': jsonPromptError }"
                      :aria-label="`${t('mcp.prompts.input')}: ${selectedPromptObj.name}`"
                      :aria-invalid="jsonPromptError"
                      :aria-describedby="jsonPromptError ? inputErrorId : undefined"
                      placeholder="{}"
                      @input="validatePromptJson(promptParams)"
                      @blur="promptParams = formatJson(promptParams)"
                    />
                    <div
                      v-if="jsonPromptError"
                      :id="inputErrorId"
                      role="alert"
                      class="absolute right-3 top-3 text-xs text-destructive"
                    >
                      {{ t('mcp.prompts.invalidJson') }}
                    </div>
                  </div>
                  <p class="text-xs text-muted-foreground">
                    {{ t('mcp.prompts.parametersHint') }}
                  </p>

                  <DcButton
                    class="w-full"
                    icon="lucide:play"
                    :loading="promptLoading"
                    :disabled="promptLoading || jsonPromptError"
                    @click="callPrompt(selectedPromptObj as PromptListEntry)"
                  >
                    {{
                      promptLoading
                        ? t('mcp.prompts.runningPrompt')
                        : t('mcp.prompts.executeButton')
                    }}
                  </DcButton>
                </div>

                <div
                  v-if="promptResult !== null"
                  ref="resultRegion"
                  role="region"
                  tabindex="-1"
                  :aria-label="`${t('mcp.prompts.resultTitle')}: ${selectedPromptObj.name}`"
                >
                  <McpJsonViewer
                    :content="promptResult ?? ''"
                    :title="t('mcp.prompts.resultTitle')"
                    readonly
                  />
                </div>
              </div>
            </ScrollArea>
          </div>
        </div>
      </div>
    </div>
  </DcSheetPanel>
</template>

<style scoped>
.line-clamp-2 {
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
</style>
