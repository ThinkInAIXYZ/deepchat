<template>
  <div class="border rounded-lg overflow-hidden">
    <div class="flex items-center p-4 hover:bg-accent cursor-default">
      <button
        type="button"
        class="flex-1 text-left rounded-sm focus-visible:ring-2 focus-visible:ring-ring"
        :aria-label="accessibleName"
        :aria-expanded="panelOpen"
        :aria-controls="knowledgePanelId"
        @click="panelOpen = !panelOpen"
      >
        <span class="flex items-center">
          <img :src="profile.logo" alt="" class="h-5 mr-2" />
          <span class="text-base font-medium">{{ title }}</span>
        </span>
        <span class="block text-sm text-muted-foreground mt-1">{{ description }}</span>
      </button>
      <div class="flex items-center gap-2">
        <TooltipProvider>
          <Tooltip :delay-duration="200">
            <TooltipTrigger as-child>
              <Switch
                :model-value="serverEnabled"
                :aria-label="accessibleName"
                :disabled="!globalEnabled || pending"
                @click.stop
                @update:model-value="knowledgeConfigs.toggleServer()"
              />
            </TooltipTrigger>
            <TooltipContent v-if="!globalEnabled">
              <p>{{ t('settings.mcp.enableToAccess') }}</p>
            </TooltipContent>
          </Tooltip>
        </TooltipProvider>
        <Icon :icon="panelOpen ? 'lucide:chevron-up' : 'lucide:chevron-down'" class="w-4 h-4" />
      </div>
    </div>
    <Collapsible v-model:open="panelOpen">
      <CollapsibleContent :id="knowledgePanelId">
        <div class="p-4 border-t space-y-4">
          <DcInlineError v-if="loadError" :error="loadError" />
          <div v-if="configs.length" class="space-y-3">
            <div
              v-for="(config, index) in configs"
              :key="index"
              class="p-3 border rounded-md relative"
            >
              <div class="absolute top-2 right-2 flex gap-2">
                <Switch
                  :model-value="config.enabled === true"
                  :aria-label="`${t('common.enabled')}: ${config.description}`"
                  :disabled="pending"
                  size="sm"
                  @update:model-value="
                    (value) => !pending && knowledgeConfigs.setEnabled(index, value)
                  "
                />
                <button
                  type="button"
                  :disabled="pending"
                  class="text-muted-foreground hover:text-primary"
                  :aria-label="`${t('common.edit')}: ${config.description}`"
                  @click="openConfig(index)"
                >
                  <Icon icon="lucide:edit" class="h-4 w-4" />
                </button>
                <button
                  type="button"
                  :disabled="pending"
                  class="text-muted-foreground hover:text-destructive"
                  :aria-label="`${t('common.delete')}: ${config.description}`"
                  @click="!pending && knowledgeConfigs.remove(index)"
                >
                  <Icon icon="lucide:trash-2" class="h-4 w-4" />
                </button>
              </div>
              <div class="grid gap-2">
                <div class="flex items-center">
                  <span class="font-medium text-sm">{{ config.description }}</span>
                </div>
                <div class="grid grid-cols-2 gap-2 text-xs text-muted-foreground">
                  <div>
                    <span class="font-medium">API Key:</span>
                    <span>{{ config.apiKey.substring(0, 8) + '****' }}</span>
                  </div>
                  <div>
                    <span class="font-medium">{{
                      multipleDatasets ? 'Dataset IDs:' : 'Dataset ID:'
                    }}</span>
                    <span>{{ datasetText(config, ', ') }}</span>
                  </div>
                  <div class="col-span-2">
                    <span class="font-medium">Endpoint:</span>
                    <span>{{ config.endpoint }}</span>
                  </div>
                </div>
              </div>
            </div>
          </div>
          <div class="flex justify-center">
            <DcButton
              type="button"
              :disabled="pending"
              size="sm"
              class="w-full flex items-center justify-center gap-2"
              variant="outline"
              @click="openAddConfig"
            >
              <Icon icon="lucide:plus" class="w-8 h-4" />
              {{ addLabel }}
            </DcButton>
          </div>
        </div>
      </CollapsibleContent>
    </Collapsible>
    <Dialog :open="dialogOpen" @update:open="setDialogOpen">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{{ editingIndex === null ? addLabel : t(profile.editLabel) }}</DialogTitle>
          <DialogDescription>{{ description }}</DialogDescription>
        </DialogHeader>
        <div class="space-y-4 py-4">
          <div class="space-y-2">
            <Label class="text-xs text-muted-foreground" :for="`${fieldPrefix}-description`">
              {{ t('settings.knowledgeBase.descriptionDesc') }}
            </Label>
            <Input
              :id="`${fieldPrefix}-description`"
              v-model="draft.description"
              :disabled="pending"
              :placeholder="t('settings.knowledgeBase.descriptionPlaceholder')"
            />
          </div>
          <div class="space-y-2">
            <Label class="text-xs text-muted-foreground" :for="`${fieldPrefix}-api-key`">
              {{ t('settings.knowledgeBase.apiKey') }}
            </Label>
            <Input
              :id="`${fieldPrefix}-api-key`"
              v-model="draft.apiKey"
              :disabled="pending"
              type="password"
              :placeholder="`${profile.name} API Key`"
            />
          </div>
          <div class="space-y-2">
            <Label class="text-xs text-muted-foreground" :for="datasetFieldId">
              {{ t('settings.knowledgeBase.datasetId') }}
            </Label>
            <Input
              :id="datasetFieldId"
              v-model="draft.datasetId"
              :disabled="pending"
              :placeholder="profile.datasetPlaceholder"
            />
          </div>
          <div class="space-y-2">
            <Label class="text-xs text-muted-foreground" :for="`${fieldPrefix}-endpoint`">
              {{ t('settings.knowledgeBase.endpoint') }}
            </Label>
            <Input
              :id="`${fieldPrefix}-endpoint`"
              v-model="draft.endpoint"
              :disabled="pending"
              :placeholder="profile.endpoint"
            />
          </div>
        </div>
        <DialogFooter>
          <DcFormActions
            :submit-status="saveStatus"
            :submit-disabled="pending || !valid"
            :cancel-disabled="pending"
            :submit-label="
              editingIndex === null ? t('settings.knowledgeBase.addConfig') : t('common.confirm')
            "
            @cancel="setDialogOpen(false)"
            @submit="saveConfig"
          />
        </DialogFooter>
        <DcInlineError v-if="operationError" :error="operationError" class="mt-2" />
      </DialogContent>
    </Dialog>
  </div>
</template>

<script lang="ts">
import difyLogo from '@/assets/images/dify.png'
import fastGptLogo from '@/assets/images/fastgpt.png'
import ragflowLogo from '@/assets/images/ragflow.png'

const profiles = {
  dify: {
    name: 'Dify',
    key: 'dify',
    logo: difyLogo,
    title: 'settings.knowledgeBase.dify',
    addLabel: 'settings.knowledgeBase.addDifyConfig',
    editLabel: 'settings.knowledgeBase.editDifyConfig',
    datasetPlaceholder: 'Dify Dataset ID',
    endpoint: 'https://api.dify.ai/v1'
  },
  fastgpt: {
    name: 'FastGPT',
    key: 'fastGpt',
    logo: fastGptLogo,
    title: 'settings.knowledgeBase.fastgptTitle',
    addLabel: 'settings.knowledgeBase.addFastGptConfig',
    editLabel: 'settings.knowledgeBase.editFastGptConfig',
    datasetPlaceholder: 'FastGPT Dataset ID',
    endpoint: 'http://localhost:3000/api'
  },
  ragflow: {
    name: 'RAGFlow',
    key: 'ragflow',
    logo: ragflowLogo,
    title: null,
    addLabel: 'settings.knowledgeBase.addRagflowConfig',
    editLabel: 'settings.knowledgeBase.editRagflowConfig',
    datasetPlaceholder: 'Dataset IDs (用逗号分隔)',
    endpoint: 'http://localhost'
  }
} as const

interface CommonConfig {
  description: string
  apiKey: string
  endpoint: string
  enabled?: boolean
}

type Config = CommonConfig & ({ datasetId: string } | { datasetIds: readonly string[] })
type Draft = CommonConfig & { datasetId: string }
</script>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRoute } from 'vue-router'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { DcFormActions } from '@dc-ui/components/form-actions'
import { useDcFormSubmit } from '@dc-ui/components/form'
import { DcInlineError } from '@dc-ui/components/inline-error'
import { Collapsible, CollapsibleContent } from '@shadcn/components/ui/collapsible'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '@shadcn/components/ui/dialog'
import { Input } from '@shadcn/components/ui/input'
import { Label } from '@shadcn/components/ui/label'
import { Switch } from '@shadcn/components/ui/switch'
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger
} from '@shadcn/components/ui/tooltip'
import { useExternalKnowledgeConfigs } from '../lib/useExternalKnowledgeConfigs'
import { settingsLeaveGuard } from '../services/settingsLeaveGuard'

const props = defineProps<{ provider: keyof typeof profiles }>()
const provider = props.provider
const profile = profiles[provider]
const multipleDatasets = provider === 'ragflow'
const fieldPrefix = `edit-${provider}`
const datasetFieldId = `${fieldPrefix}-${multipleDatasets ? 'dataset-ids' : 'dataset-id'}`
const { t } = useI18n()
const title = computed(() => (profile.title ? t(profile.title) : profile.name))
const accessibleName = computed(() => (provider === 'dify' ? title.value : profile.name))
const description = computed(() => t(`settings.knowledgeBase.${provider}Description`))
const addLabel = computed(() => t(profile.addLabel))
const knowledgePanelId = useId()
const route = useRoute()

function isConfig(value: unknown): value is Config {
  if (typeof value !== 'object' || value === null) return false
  const config = value as Record<string, unknown>
  return (
    typeof config.description === 'string' &&
    typeof config.apiKey === 'string' &&
    typeof config.endpoint === 'string' &&
    (config.enabled === undefined || typeof config.enabled === 'boolean') &&
    (multipleDatasets
      ? Array.isArray(config.datasetIds) && config.datasetIds.every((id) => typeof id === 'string')
      : typeof config.datasetId === 'string')
  )
}

function datasetText(config: Config, separator: string) {
  if (multipleDatasets && 'datasetIds' in config) return config.datasetIds.join(separator)
  return 'datasetId' in config ? config.datasetId : ''
}

const knowledgeConfigs = useExternalKnowledgeConfigs({
  serverName: `${profile.key}Knowledge`,
  codePrefix: `settings.knowledgeBase.${profile.key}`,
  diagnosticName: `${profile.name}Knowledge`,
  isConfig,
  clone: (config) =>
    multipleDatasets && 'datasetIds' in config
      ? { ...config, datasetIds: [...config.datasetIds] }
      : { ...config }
})
const { configs, loadError, serverEnabled, globalEnabled, pending } = knowledgeConfigs
const panelOpen = ref(false)
const dialogOpen = ref(false)
const editingIndex = ref<number | null>(null)
const emptyDraft = (): Draft => ({
  description: '',
  apiKey: '',
  datasetId: '',
  endpoint: profile.endpoint,
  enabled: true
})
const draft = ref(emptyDraft())
const initialSignature = ref('')
const dirty = computed(
  () => dialogOpen.value && JSON.stringify(draft.value) !== initialSignature.value
)
const valid = computed(() =>
  Boolean(
    draft.value.apiKey.trim() && draft.value.datasetId.trim() && draft.value.description.trim()
  )
)
const operationError = ref<string | null>(null)
const { status: saveStatus, run: runSave } = useDcFormSubmit()

function openConfig(index: number | null) {
  if (pending.value) return
  editingIndex.value = index
  const config = index === null ? undefined : configs.value[index]
  draft.value = config ? { ...config, datasetId: datasetText(config, ',') } : emptyDraft()
  initialSignature.value = JSON.stringify(draft.value)
  dialogOpen.value = true
}

const openAddConfig = () => openConfig(null)
defineExpose({ openAddConfig })

function resetDialog() {
  dialogOpen.value = false
  editingIndex.value = null
  draft.value = emptyDraft()
  operationError.value = null
}

function setDialogOpen(open: boolean) {
  if (open) dialogOpen.value = true
  else if (!pending.value) resetDialog()
}

async function saveConfig() {
  if (pending.value || !valid.value) return
  operationError.value = null
  const { description, apiKey, datasetId, endpoint, enabled } = draft.value
  const common = { description: description.trim(), apiKey, endpoint: endpoint.trim(), enabled }
  const config = multipleDatasets
    ? {
        ...common,
        datasetIds: datasetId
          .split(',')
          .map((id) => id.trim())
          .filter(Boolean)
      }
    : { ...draft.value, description: common.description, endpoint: common.endpoint }
  try {
    await runSave(async () => {
      if (!(await knowledgeConfigs.save(editingIndex.value, config, resetDialog))) {
        throw new Error('save configuration rejected')
      }
    })
  } catch (error) {
    const diagnosticName = multipleDatasets ? 'Ragflow' : profile.name
    console.error(`[${diagnosticName}KnowledgeSettings] save configuration failed`, error)
    operationError.value =
      knowledgeConfigs.operation.lastError.value?.title ?? t('common.error.operationFailed')
  }
}

watch(
  () => route.query.subtab,
  (subtab) => {
    if (subtab === provider) panelOpen.value = true
  },
  { immediate: true }
)
const leaveGuardLease = settingsLeaveGuard.register({
  id: `${provider}-knowledge-config`,
  onDiscard: () => setDialogOpen(false)
})
watch(
  [pending, dirty],
  ([busy, changed]) => {
    leaveGuardLease.setRisk(busy ? 'busy' : changed ? 'dirty' : 'clean')
  },
  { immediate: true, flush: 'sync' }
)
onBeforeUnmount(() => leaveGuardLease.release())
</script>
