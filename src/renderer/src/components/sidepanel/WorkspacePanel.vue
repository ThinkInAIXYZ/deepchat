<template>
  <div ref="workspaceRoot" class="flex h-full min-h-0 min-w-0 flex-1 overflow-hidden">
    <div
      v-if="!isSingleItemViewerActive"
      class="flex h-full min-h-0 flex-1 flex-col overflow-hidden bg-card"
    >
      <div class="flex h-full min-h-0 flex-col">
        <div class="dc-overscroll-contain min-h-0 flex-1 overflow-auto pb-2">
          <section data-testid="agent-activity-panel">
            <button
              class="flex min-h-8 w-full items-center gap-2 border-b bg-muted px-3 py-1.5 text-start text-xs font-medium hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
              type="button"
              :aria-expanded="sessionState.sections.subagents"
              :aria-controls="`${sectionId}-subagents`"
              @click="sidepanelStore.toggleSection(props.sessionId, 'subagents')"
            >
              <Icon icon="lucide:git-fork" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span class="flex-1 truncate">{{ t('chat.orchestration.activityTitle') }}</span>
              <span v-if="liveDelegationCount > 0" class="text-[11px] text-muted-foreground">
                {{ liveDelegationCount }}
              </span>
              <Icon
                :icon="
                  sessionState.sections.subagents ? 'lucide:chevron-down' : 'lucide:chevron-right'
                "
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
              />
            </button>
            <div
              :id="`${sectionId}-subagents`"
              v-show="sessionState.sections.subagents"
              class="px-2 pb-2"
            >
              <LiveDelegationPanel
                :session-id="props.sessionId"
                @count-changed="liveDelegationCount = $event"
              />
            </div>
          </section>

          <section>
            <button
              class="flex min-h-8 w-full items-center gap-2 border-b bg-muted px-3 py-1.5 text-start text-xs font-medium hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
              type="button"
              :aria-expanded="sessionState.sections.files"
              :aria-controls="`${sectionId}-files`"
              @click="sidepanelStore.toggleSection(props.sessionId, 'files')"
            >
              <Icon icon="lucide:folder-tree" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span class="flex-1 truncate">{{ t('chat.workspace.sections.files') }}</span>
              <Icon
                :icon="sessionState.sections.files ? 'lucide:chevron-down' : 'lucide:chevron-right'"
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
              />
            </button>
            <div :id="`${sectionId}-files`" v-show="sessionState.sections.files" class="pb-2">
              <div
                v-if="!props.workspacePath"
                class="mx-2 rounded-lg border border-dashed border-muted-foreground/30 px-3 py-4 text-center"
                :class="{ 'border-primary bg-primary/5': isDragging }"
                @dragenter.prevent="isDragging = true"
                @dragover.prevent="handleDragOver"
                @dragleave="handleDragLeave"
                @drop.prevent="handleDrop"
              >
                <Icon
                  icon="lucide:folder-plus"
                  class="mx-auto mb-2 h-6 w-6 text-muted-foreground"
                />
                <p class="mb-2 text-xs font-medium text-foreground">
                  {{ t('chat.workspace.files.noWorkspace.title') }}
                </p>
                <p class="mb-3 text-[11px] text-muted-foreground">
                  {{ t('chat.workspace.files.noWorkspace.description') }}
                </p>
                <DcButton variant="outline" size="sm" class="h-7 text-xs" @click="selectFolder">
                  <Icon icon="lucide:folder-open" class="mr-1.5 h-3.5 w-3.5" />
                  {{ t('chat.workspace.files.noWorkspace.button') }}
                </DcButton>
              </div>
              <div v-else-if="loadingFiles" class="px-3 py-2 text-[11px] text-muted-foreground">
                {{ t('chat.workspace.files.loading') }}
              </div>
              <div
                v-if="watchStatusBanner"
                data-testid="workspace-watch-status"
                class="mx-2 mb-1 flex items-start gap-1.5 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-1.5 text-[11px] leading-snug text-amber-700 dark:text-amber-300"
              >
                <Icon icon="lucide:triangle-alert" class="mt-0.5 h-3.5 w-3.5 shrink-0" />
                <span class="min-w-0 flex-1 break-words">{{ watchStatusBanner }}</span>
              </div>
              <ul>
                <WorkspaceFileNode
                  v-for="node in fileTree"
                  :key="node.path"
                  :node="node"
                  :depth="0"
                  :selected-path="sessionState.selectedFilePath"
                  @toggle="toggleNode"
                  @append-path="handleFileSelect"
                  @insert-path="handleInsertFileReference"
                />
              </ul>
            </div>
          </section>

          <section v-if="gitState">
            <button
              class="flex min-h-8 w-full items-center gap-2 border-b bg-muted px-3 py-1.5 text-start text-xs font-medium hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
              type="button"
              :aria-expanded="sessionState.sections.git"
              :aria-controls="`${sectionId}-git`"
              @click="sidepanelStore.toggleSection(props.sessionId, 'git')"
            >
              <Icon icon="lucide:git-branch" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span class="flex-1 truncate">{{ t('chat.workspace.sections.git') }}</span>
              <span class="text-[11px] text-muted-foreground">{{ gitState.changes.length }}</span>
              <Icon
                :icon="sessionState.sections.git ? 'lucide:chevron-down' : 'lucide:chevron-right'"
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
              />
            </button>
            <div :id="`${sectionId}-git`" v-show="sessionState.sections.git" class="pb-2">
              <button
                v-for="change in gitState.changes"
                :key="change.path"
                :data-workspace-path="change.path"
                :aria-current="sessionState.selectedDiffPath === change.path ? 'true' : undefined"
                class="flex w-full items-center gap-2 px-3 py-2 text-left text-xs transition-colors"
                :class="
                  sessionState.selectedDiffPath === change.path
                    ? 'bg-accent text-accent-foreground'
                    : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'
                "
                type="button"
                @click="handleDiffSelect(change.path)"
              >
                <span class="w-4 shrink-0 text-center font-mono text-[11px]">
                  {{ formatGitFlag(change) }}
                </span>
                <span class="min-w-0 flex-1 truncate">{{ change.relativePath }}</span>
              </button>
              <div
                v-if="gitState.changes.length === 0"
                class="px-3 py-2 text-[11px] text-muted-foreground"
              >
                {{ t('chat.workspace.git.clean') }}
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>

    <WorkspaceViewer
      v-if="isWorkspaceViewerVisible"
      ref="viewerRef"
      :session-id="props.sessionId"
      :file-preview="selectedFilePreview"
      :git-diff="selectedGitDiff"
      :loading-file-preview="loadingFilePreview"
      :loading-git-diff="loadingGitDiff"
      :is-fullscreen="props.isFullscreen"
      :show-back-button="isSingleItemViewerActive"
      @back="handleViewerBack"
      @toggle-fullscreen="emit('toggle-fullscreen')"
    />
  </div>
</template>

<script setup lang="ts">
import { nextTick, useId, computed, ref, toRef } from 'vue'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { useI18n } from 'vue-i18n'
import { createFileClient } from '@api/FileClient'
import { createProjectClient } from '@api/ProjectClient'
import { createWorkspaceClient } from '@api/WorkspaceClient'
import WorkspaceFileNode from '@/components/workspace/WorkspaceFileNode.vue'
import LiveDelegationPanel from './LiveDelegationPanel.vue'
import WorkspaceViewer from './WorkspaceViewer.vue'
import { useWorkspaceSync } from './composables/useWorkspaceSync'
import { useSidepanelStore } from '@/stores/ui/sidepanel'
import type { WorkspaceGitFileChange } from '@shared/types/workspace'

const props = defineProps<{
  sessionId: string
  workspacePath: string | null
  isFullscreen?: boolean
}>()

const emit = defineEmits<{
  'update:workspacePath': [path: string | null]
  'toggle-fullscreen': []
  'insert-file-reference': [filePath: string]
}>()

const { t } = useI18n()
const sidepanelStore = useSidepanelStore()
const workspaceClient = createWorkspaceClient()
const projectClient = createProjectClient()
const fileClient = createFileClient()
const liveDelegationCount = ref(0)

const sessionState = computed(() => sidepanelStore.getSessionState(props.sessionId))
const {
  fileTree,
  selectedFilePreview,
  selectedGitDiff,
  gitState,
  watchStatus,
  loadingFiles,
  loadingFilePreview,
  loadingGitDiff,
  toggleNode
} = useWorkspaceSync({
  sessionId: toRef(props, 'sessionId'),
  workspacePath: toRef(props, 'workspacePath'),
  active: computed(() => sidepanelStore.open),
  sessionState,
  workspaceClient,
  sidepanelStore
})

const watchStatusBanner = computed(() => {
  if (!props.workspacePath || !watchStatus.value || watchStatus.value.health === 'healthy') {
    return null
  }

  return watchStatus.value.health === 'failed'
    ? t('chat.workspace.files.watchStatus.failed')
    : t('chat.workspace.files.watchStatus.degraded')
})

const workspaceRoot = ref<HTMLElement | null>(null)
const viewerRef = ref<{ focus: () => void } | null>(null)
const sectionId = useId()
const focusViewer = () => void nextTick(() => viewerRef.value?.focus())

const handleFileSelect = (filePath: string) => {
  sidepanelStore.selectFile(props.sessionId, filePath, {
    open: false,
    viewMode: 'preview'
  })
  focusViewer()
}

const isSingleItemViewerActive = computed(() => {
  const state = sessionState.value
  return Boolean(state.selectedFilePath || state.selectedDiffPath)
})

const isWorkspaceViewerVisible = computed(() => {
  const state = sessionState.value
  return Boolean(state.selectedFilePath || state.selectedDiffPath)
})

const handleViewerBack = async () => {
  const state = sessionState.value
  const path = state.selectedFilePath || state.selectedDiffPath
  if (state.selectedFilePath) sidepanelStore.clearFile(props.sessionId)
  else if (state.selectedDiffPath) sidepanelStore.clearDiff(props.sessionId)
  await nextTick()
  const target = Array.from(
    workspaceRoot.value?.querySelectorAll<HTMLElement>('[data-workspace-path]') ?? []
  ).find((element) => element.dataset.workspacePath === path)
  target?.focus()
}

const handleInsertFileReference = (filePath: string) => {
  emit('insert-file-reference', filePath)
}

const handleDiffSelect = (filePath: string) => {
  sidepanelStore.selectDiff(props.sessionId, filePath, { open: false })
  focusViewer()
}

const formatGitFlag = (change: WorkspaceGitFileChange) => {
  return change.stagedStatus || change.unstagedStatus || 'M'
}

const isDragging = ref(false)

async function selectFolder() {
  try {
    const selectedPath = await projectClient.selectDirectory()
    if (selectedPath) {
      emit('update:workspacePath', selectedPath)
    }
  } catch (e) {
    console.error('Failed to select folder:', e)
  }
}

function handleDragOver(event: DragEvent) {
  event.preventDefault()
  if (event.dataTransfer) {
    event.dataTransfer.dropEffect = 'copy'
  }
  if (hasDroppedFiles(event)) {
    isDragging.value = true
  }
}

function handleDragLeave(event: DragEvent) {
  // Only reset dragging if we're leaving the drop zone entirely, not entering a child element
  const relatedTarget = event.relatedTarget as EventTarget | null
  if (
    !relatedTarget ||
    !(event.currentTarget instanceof Node) ||
    !event.currentTarget.contains(relatedTarget as Node)
  ) {
    isDragging.value = false
  }
}

async function handleDrop(event: DragEvent) {
  event.preventDefault()
  isDragging.value = false

  const file = getDroppedFile(event)
  if (!file) {
    console.log('[WorkspacePanel] No files in drop event')
    return
  }

  const filePath = getDroppedFilePath(file)

  console.log('[WorkspacePanel] Dropped file:', filePath, file.name)

  if (!filePath) {
    console.log('[WorkspacePanel] No file path available - drag from browser')
    return
  }

  try {
    const isDirectory = await fileClient.isDirectory(filePath)
    if (!isDirectory) {
      console.warn('[WorkspacePanel] Dropped path is not a directory:', filePath)
      return
    }

    console.log('[WorkspacePanel] Setting project dir to:', filePath)
    emit('update:workspacePath', filePath)
    console.log('[WorkspacePanel] Project dir set successfully')
  } catch (e) {
    console.error('[WorkspacePanel] Failed to set workspace from drop:', e)
  }
}

function hasDroppedFiles(event: DragEvent): boolean {
  if (event.dataTransfer?.types.includes('Files')) {
    return true
  }

  return Boolean(
    event.dataTransfer?.items &&
    Array.from(event.dataTransfer.items).some((item) => item.kind === 'file')
  )
}

function getDroppedFile(event: DragEvent): File | null {
  const droppedFiles = event.dataTransfer?.files
  if (droppedFiles && droppedFiles.length > 0) {
    return droppedFiles[0] ?? null
  }

  const droppedItems = event.dataTransfer?.items
  if (!droppedItems || droppedItems.length === 0) {
    return null
  }

  for (const item of Array.from(droppedItems)) {
    if (item.kind !== 'file') {
      continue
    }

    const file = item.getAsFile()
    if (file) {
      return file
    }
  }

  return null
}

function getDroppedFilePath(file: File): string | null {
  const preloadPath = fileClient.getPathForFile(file).trim()
  if (preloadPath) {
    return preloadPath
  }

  const legacyPath = (file as File & { path?: string }).path?.trim()
  return legacyPath || null
}
</script>
