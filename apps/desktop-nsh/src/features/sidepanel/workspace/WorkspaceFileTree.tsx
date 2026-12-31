import { Clipboard, Text, View } from 'nsh'
import { Tree, type TreeEntry, type TreeItem } from 'nsh/base'
import type { WorkspaceFileNode } from '@shared/types/workspace'
import { coreStatus, createWorkspaceClient } from '../../../api'
import { quoteToComposer } from '../../../stores/uiLayoutStore'
import { Badge, ContextMenu, Icon, pushToast, tr } from '../../../ui'
import { normalizeWorkspaceKey } from '../utils'
import {
  expandWorkspaceDirectory,
  gitStatusByPath,
  openWorkspaceFile,
  setWorkspaceExpandedIds,
  setWorkspaceSelectedPath,
  workspaceExpandedIds,
  workspaceNodes,
  workspaceSearchResults,
  workspaceSelectedPath
} from './useWorkspaceSync'

function toTreeItems(nodes: WorkspaceFileNode[]): TreeItem[] {
  return nodes.map((node) => ({
    id: node.path,
    label: node.name,
    expandable: node.isDirectory,
    children: node.children ? toTreeItems(node.children) : undefined
  }))
}

function findNode(nodes: WorkspaceFileNode[], targetPath: string): WorkspaceFileNode | null {
  for (const node of nodes) {
    if (node.path === targetPath) return node
    if (node.children) {
      const hit = findNode(node.children, targetPath)
      if (hit) return hit
    }
  }
  return null
}

function gitBadgeFor(
  path: string
): { label: string; variant: 'warning' | 'success' | 'destructive' | 'outline' } | null {
  const statusMap = gitStatusByPath()
  const normalized = normalizeWorkspaceKey(path)
  const change = statusMap[path] ?? (normalized ? statusMap[normalized] : undefined)
  if (!change) return null
  const code = change.unstagedStatus || change.stagedStatus || change.type[0]?.toUpperCase() || 'M'
  if (change.type === 'added' || change.type === 'untracked') {
    return { label: code, variant: 'success' }
  }
  if (change.type === 'deleted') {
    return { label: code, variant: 'destructive' }
  }
  return { label: code, variant: 'warning' }
}

export function WorkspaceFileTree() {
  const visibleNodes = () => workspaceSearchResults() ?? workspaceNodes()
  const items = () => toTreeItems(visibleNodes())

  const renderEntry = (entry: TreeEntry) => {
    const gitBadge = gitBadgeFor(entry.id)
    return (
      <ContextMenu
        items={[
          {
            id: 'quote',
            label: tr('chat.workspace.files.contextMenu.insertPath'),
            icon: 'message-square',
            onSelect: () => {
              quoteToComposer(`@${entry.id} `)
              pushToast({
                title: tr('chat.workspace.files.contextMenu.insertPath'),
                tone: 'info',
                durationMs: 1500
              })
            }
          },
          {
            id: 'copy-path',
            label: tr('common.copy'),
            icon: 'copy',
            onSelect: () => {
              void Clipboard.writeText(entry.id)
              pushToast({ title: tr('common.copied'), tone: 'success', durationMs: 1500 })
            }
          },
          {
            id: 'reveal',
            label: tr('chat.workspace.files.contextMenu.revealInFolder'),
            icon: 'folder-open',
            separatorBefore: true,
            onSelect: () => {
              if (coreStatus().state === 'ready') {
                void createWorkspaceClient().revealFileInFolder(entry.id)
              }
            }
          },
          {
            id: 'open-external',
            label: tr('chat.workspace.files.contextMenu.openWithSystemDefault'),
            icon: 'external-link',
            onSelect: () => {
              if (coreStatus().state === 'ready') {
                void createWorkspaceClient().openFile(entry.id)
              }
            }
          }
        ]}
      >
        <View
          testID={`workspace-tree-node-${entry.label}`}
          class="flex-row items-center justify-between gap-2 py-1 pr-2 rounded-md"
          style={{ paddingLeft: 8 + entry.depth * 14 }}
        >
          <View class="flex-row items-center gap-1.5 flex-1">
            <Icon name={entry.folder ? 'folder' : 'file-code'} size={14} />
            <Text class="text-xs text-foreground flex-1 truncate">{entry.label}</Text>
          </View>
          <If when={gitBadge}>{(b) => <Badge label={b().label} variant={b().variant} />}</If>
        </View>
      </ContextMenu>
    )
  }

  return (
    <Tree
      testID="workspace-file-tree"
      items={items()}
      expanded={workspaceExpandedIds()}
      selected={workspaceSelectedPath()}
      accessibilityLabel={tr('chat.workspace.sections.files')}
      class="flex-1"
      listClass="p-1.5"
      itemClass="rounded-md hover:bg-accent selected:bg-accent"
      renderItem={renderEntry}
      onExpandedChange={(ev) => setWorkspaceExpandedIds(ev.expanded)}
      onExpand={(ev) => {
        void expandWorkspaceDirectory(ev.id)
      }}
      onSelectedChange={(ev) => {
        setWorkspaceSelectedPath(ev.selected)
        const node = findNode(visibleNodes(), ev.selected)
        if (node && !node.isDirectory) {
          void openWorkspaceFile(node.path)
        }
      }}
      onAction={(ev) => {
        const node = findNode(visibleNodes(), ev.id)
        if (node && !node.isDirectory) {
          void openWorkspaceFile(node.path)
        }
      }}
    />
  )
}
