<template>
  <li>
    <ContextMenu>
      <ContextMenuTrigger as-child>
        <button
          class="flex min-h-7 w-full cursor-grab items-center gap-1.5 px-4 py-1 text-start text-xs hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring active:cursor-grabbing"
          :class="{ 'bg-sidebar-accent font-medium': node.path === selectedPath }"
          :aria-current="node.path === selectedPath ? 'true' : undefined"
          :style="{ paddingInlineStart: `${16 + depth * 12}px` }"
          type="button"
          :data-workspace-path="node.path"
          :aria-expanded="node.isDirectory ? Boolean(node.expanded) : undefined"
          :aria-controls="node.isDirectory ? childrenId : undefined"
          draggable="true"
          @click="handleClick"
          @dragstart="handleDragStart"
        >
          <!-- Expand/collapse icon for directories -->
          <Icon
            v-if="node.isDirectory"
            :icon="node.expanded ? 'lucide:chevron-down' : 'lucide:chevron-right'"
            class="h-3 w-3 flex-shrink-0 text-muted-foreground"
          />
          <span v-else class="w-3" />

          <!-- File/folder icon -->
          <Icon :icon="iconName" class="h-3.5 w-3.5 flex-shrink-0 text-muted-foreground" />

          <!-- Name -->
          <span class="truncate text-foreground" :title="node.name">
            {{ node.name }}
          </span>
        </button>
      </ContextMenuTrigger>

      <ContextMenuContent class="w-48">
        <ContextMenuItem v-if="!node.isDirectory" @select="handleOpenFile">
          <Icon icon="lucide:external-link" class="h-4 w-4" />
          {{ t('chat.workspace.files.contextMenu.openFile') }}
        </ContextMenuItem>
        <ContextMenuItem @select="handleRevealInFolder">
          <Icon icon="lucide:folder-open-dot" class="h-4 w-4" />
          {{ t('chat.workspace.files.contextMenu.revealInFolder') }}
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem @select="handleAppendFromMenu">
          <Icon icon="lucide:arrow-down-left" class="h-4 w-4" />
          {{ t('chat.workspace.files.contextMenu.insertPath') }}
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>

    <!-- Recursive children -->
    <ul v-if="node.isDirectory" v-show="node.expanded" :id="childrenId">
      <WorkspaceFileNode
        v-for="child in node.children"
        :key="child.path"
        :node="child"
        :depth="depth + 1"
        :selected-path="selectedPath"
        @toggle="$emit('toggle', $event)"
        @append-path="$emit('append-path', $event)"
        @insert-path="$emit('insert-path', $event)"
      />
    </ul>
  </li>
</template>

<script setup lang="ts">
import { computed, useId } from 'vue'
import { Icon } from '@iconify/vue'
import { useI18n } from 'vue-i18n'
import { createWorkspaceClient } from '@api/WorkspaceClient'
import { setChatInputWorkspaceItemDragData } from '@/lib/chatInputWorkspaceReference'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger
} from '@shadcn/components/ui/context-menu'
import type { WorkspaceFileNode } from '@shared/types/workspace'

const props = defineProps<{
  node: WorkspaceFileNode
  depth: number
  selectedPath?: string | null
}>()

const emit = defineEmits<{
  toggle: [node: WorkspaceFileNode]
  'append-path': [filePath: string]
  'insert-path': [filePath: string]
}>()

const { t } = useI18n()
const workspaceClient = createWorkspaceClient()
const childrenId = useId()

const extensionIconMap: Record<string, string> = {
  pdf: 'lucide:file-text',
  md: 'lucide:file-text',
  markdown: 'lucide:file-text',
  txt: 'lucide:file-text',
  js: 'lucide:file-code',
  ts: 'lucide:file-code',
  tsx: 'lucide:file-code',
  jsx: 'lucide:file-code',
  vue: 'lucide:file-code',
  json: 'lucide:file-json',
  yml: 'lucide:file-cog',
  yaml: 'lucide:file-cog',
  png: 'lucide:image',
  jpg: 'lucide:image',
  jpeg: 'lucide:image',
  gif: 'lucide:image',
  svg: 'lucide:image',
  mp4: 'lucide:file-video',
  mov: 'lucide:file-video',
  mp3: 'lucide:music',
  wav: 'lucide:music',
  zip: 'lucide:archive',
  tar: 'lucide:archive',
  gz: 'lucide:archive'
}

const iconName = computed(() => {
  if (props.node.isDirectory) {
    return props.node.expanded ? 'lucide:folder-open' : 'lucide:folder-closed'
  }
  const ext = props.node.name.split('.').pop()?.toLowerCase()
  if (ext && extensionIconMap[ext]) {
    return extensionIconMap[ext]
  }
  return 'lucide:file'
})

const emitAppendPath = () => emit('append-path', props.node.path)
const emitInsertPath = () => emit('insert-path', props.node.path)

const handleClick = () => {
  if (props.node.isDirectory) {
    emit('toggle', props.node)
    return
  }

  emitAppendPath()
}

const handleOpenFile = async () => {
  if (props.node.isDirectory) {
    return
  }

  try {
    await workspaceClient.openFile(props.node.path)
  } catch (error) {
    console.error(`[Workspace] Failed to open file: ${props.node.path}`, error)
  }
}

const handleRevealInFolder = async () => {
  try {
    await workspaceClient.revealFileInFolder(props.node.path)
  } catch (error) {
    console.error(`[Workspace] Failed to reveal path: ${props.node.path}`, error)
  }
}

const handleAppendFromMenu = () => {
  emitInsertPath()
}

const handleDragStart = (event: DragEvent) => {
  setChatInputWorkspaceItemDragData(event.dataTransfer, {
    path: props.node.path,
    isDirectory: props.node.isDirectory
  })
}
</script>
