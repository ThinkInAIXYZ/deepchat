<script setup lang="ts">
import { nextTick, ref, computed, watch } from 'vue'
import { Icon } from '@iconify/vue'
import { DcEmpty } from '@dc-ui/components/empty'
import { DcButton } from '@dc-ui/components/button'
import { Spinner } from '@shadcn/components/ui/spinner'
import { DcBadge } from '@dc-ui/components/badge'
import { ScrollArea } from '@shadcn/components/ui/scroll-area'
import { DcSheetPanel } from '@dc-ui/components/sheet-panel'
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
import type { ResourceListEntry } from '@shared/types/mcp'

interface Props {
  serverName?: string
}

const props = defineProps<Props>()
const open = defineModel<boolean>('open')

const mcpStore = useMcpStore()
const { t } = useI18n()

const selectedResource = ref<string>('')
const resourceContent = ref<string | null>(null)
const resourceLoading = ref(false)
const resultRegion = ref<HTMLElement | null>(null)

const serverResources = computed(() => {
  if (props.serverName) {
    return mcpStore.resources.filter((resource) => resource.client.name === props.serverName)
  }
  return mcpStore.resources
})

watch(open, (newOpen) => {
  if (newOpen) {
    selectedResource.value = ''
    resourceContent.value = null
  }
})

watch(selectedResource, () => {
  resourceContent.value = null
})

const selectResource = (resource: ResourceListEntry) => {
  selectedResource.value = resource.uri
}

const loadResourceContent = async (resource: ResourceListEntry) => {
  if (!resource) return

  const opener = document.activeElement
  try {
    resourceLoading.value = true
    const result = await mcpStore.readResource(resource)

    if (selectedResource.value !== resource.uri) return
    if (result && typeof result === 'object') {
      if ('text' in result && result.text) {
        resourceContent.value = result.text
      } else if ('content' in result) {
        const typedResult = result as { content: unknown }
        resourceContent.value =
          typeof typedResult.content === 'string'
            ? typedResult.content
            : JSON.stringify(typedResult.content, null, 2)
      } else {
        resourceContent.value = JSON.stringify(result, null, 2)
      }
    } else {
      resourceContent.value = typeof result === 'string' ? result : JSON.stringify(result, null, 2)
    }
  } catch (error) {
    console.error('加载资源内容失败:', error)
    if (selectedResource.value === resource.uri) {
      resourceContent.value = `${t('mcp.errors.readResourceFailed')}: ${error}`
    }
  } finally {
    resourceLoading.value = false
    await nextTick()
    if (
      open.value &&
      selectedResource.value === resource.uri &&
      (document.activeElement === document.body || document.activeElement === opener)
    ) {
      resultRegion.value?.focus()
    }
  }
}

const selectedResourceObj = computed(() => {
  return serverResources.value.find((r) => r.uri === selectedResource.value)
})

const getResourceIcon = (uri: string) => {
  if (uri.endsWith('.json')) return 'lucide:file-json'
  if (uri.endsWith('.txt')) return 'lucide:file-text'
  if (uri.endsWith('.md')) return 'lucide:file-text'
  if (uri.endsWith('.csv')) return 'lucide:file-spreadsheet'
  if (uri.endsWith('.xml')) return 'lucide:file-code'
  if (uri.startsWith('http')) return 'lucide:globe'
  return 'lucide:file'
}

const getResourceType = (uri: string) => {
  if (uri.endsWith('.json')) return 'JSON'
  if (uri.endsWith('.txt')) return 'Text'
  if (uri.endsWith('.md')) return 'Markdown'
  if (uri.endsWith('.csv')) return 'CSV'
  if (uri.endsWith('.xml')) return 'XML'
  if (uri.startsWith('http')) return 'URL'
  return 'File'
}
</script>

<template>
  <DcSheetPanel
    v-model:open="open"
    :title="`${t('settings.mcp.tabs.resources')}: ${props.serverName ?? 'MCP'}`"
    :description="t('mcp.resources.dialogDescription')"
    icon="lucide:folder"
    width-class="w-4/5 min-w-[80vw] max-w-[80vw]"
    :scroll-body="false"
  >
    <div class="flex flex-col flex-1 overflow-hidden">
      <p role="status" aria-atomic="true" class="sr-only">
        {{
          resourceLoading
            ? t('mcp.resources.loading')
            : resourceContent !== null
              ? t('mcp.tools.resultTitle')
              : ''
        }}
      </p>
      <div class="shrink-0 px-4 py-4 lg:hidden">
        <Select v-model="selectedResource">
          <SelectTrigger class="w-full" :aria-label="t('settings.mcp.tabs.resources')">
            <SelectValue :placeholder="t('mcp.resources.selectResource')" />
          </SelectTrigger>
          <SelectContent>
            <SelectItem
              v-for="resource in serverResources"
              :key="resource.uri"
              :value="resource.uri"
            >
              {{ resource.name || resource.uri }}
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
              v-else-if="serverResources.length === 0"
              icon="lucide:folder"
              :title="t('mcp.resources.noResourcesAvailable')"
              class="border-0 py-8"
            />

            <div v-else class="p-2 space-y-1">
              <DcButton
                v-for="resource in serverResources"
                :key="resource.uri"
                variant="ghost"
                class="w-full justify-start h-auto p-3 text-left"
                :class="{
                  'bg-accent text-accent-foreground': selectedResource === resource.uri
                }"
                :aria-pressed="selectedResource === resource.uri"
                @click="selectResource(resource)"
              >
                <div class="flex items-start space-x-2 w-full">
                  <Icon
                    :icon="getResourceIcon(resource.uri)"
                    class="h-4 w-4 text-primary mt-0.5 shrink-0"
                  />
                  <div class="flex-1 min-w-0">
                    <div class="font-medium text-sm truncate">
                      {{ resource.name || resource.uri }}
                    </div>
                    <div class="text-xs text-muted-foreground truncate mt-1">
                      {{ resource.uri }}
                    </div>
                    <div class="flex items-center mt-2 space-x-1">
                      <DcBadge variant="outline" class="text-xs">
                        {{ resource.client.name }}
                      </DcBadge>
                      <DcBadge variant="secondary" class="text-xs">
                        {{ getResourceType(resource.uri) }}
                      </DcBadge>
                    </div>
                  </div>
                </div>
              </DcButton>
            </div>
          </ScrollArea>
        </div>

        <div class="flex-1 flex flex-col overflow-hidden lg:w-2/3 min-h-0">
          <div v-if="!selectedResourceObj" class="flex items-center justify-center h-full">
            <div class="text-center">
              <div
                class="mx-auto w-12 h-12 bg-muted/30 rounded-full flex items-center justify-center mb-3"
              >
                <Icon icon="lucide:mouse-pointer-click" class="h-5 w-5 text-muted-foreground" />
              </div>
              <h3 class="text-base font-medium text-foreground mb-2">
                {{ t('mcp.resources.selectResource') }}
              </h3>
            </div>
          </div>

          <div v-else class="h-full flex flex-col overflow-hidden min-h-0">
            <ScrollArea class="flex-1 min-h-0">
              <div class="px-4 py-4 space-y-4 pb-8">
                <div>
                  <div class="flex items-center space-x-2 mb-2">
                    <Icon
                      :icon="getResourceIcon(selectedResourceObj.uri)"
                      class="h-5 w-5 text-primary"
                    />
                    <h2 class="text-lg font-semibold">
                      {{ selectedResourceObj.name || selectedResourceObj.uri }}
                    </h2>
                  </div>
                  <div class="flex items-center mt-2 space-x-2">
                    <DcBadge variant="outline">{{ selectedResourceObj.client.name }}</DcBadge>
                    <DcBadge variant="secondary">{{
                      getResourceType(selectedResourceObj.uri)
                    }}</DcBadge>
                  </div>
                </div>

                <div class="space-y-2">
                  <h3 class="text-sm font-medium text-foreground">Resource URI</h3>
                  <div class="p-2 bg-muted/30 rounded-md border border-border/30">
                    <code class="text-xs font-mono text-foreground break-all">{{
                      selectedResourceObj.uri
                    }}</code>
                  </div>
                </div>

                <div>
                  <DcButton
                    class="w-full"
                    :disabled="resourceLoading"
                    @click="loadResourceContent(selectedResourceObj as ResourceListEntry)"
                  >
                    <Spinner v-if="resourceLoading" data-icon="inline-start" />
                    <Icon v-else icon="lucide:download" data-icon="inline-start" />
                    {{
                      resourceLoading ? t('mcp.resources.loading') : t('mcp.resources.loadContent')
                    }}
                  </DcButton>
                </div>

                <div
                  v-if="resourceContent !== null || resourceLoading"
                  ref="resultRegion"
                  role="region"
                  tabindex="-1"
                  :aria-label="`${t('mcp.tools.resultTitle')}: ${selectedResourceObj.name || selectedResourceObj.uri}`"
                  :aria-busy="resourceLoading"
                >
                  <McpJsonViewer
                    :content="resourceContent ?? ''"
                    :loading="resourceLoading"
                    :title="t('mcp.tools.resultTitle')"
                    readonly
                  />
                </div>

                <DcEmpty
                  v-else
                  icon="lucide:file-text"
                  :title="t('mcp.resources.loadContent')"
                  :description="t('mcp.resources.pleaseSelect')"
                  class="border-0 py-12"
                />
              </div>
            </ScrollArea>
          </div>
        </div>
      </div>
    </div>
  </DcSheetPanel>
</template>
