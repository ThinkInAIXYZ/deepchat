<template>
  <SettingsPageShell
    :title="t('settings.environments.title')"
    :description="t('settings.environments.description')"
    :scrollable="false"
    data-testid="settings-environments-page"
  >
    <template #actions>
      <DcButton
        variant="outline"
        size="sm"
        :disabled="pageOperationPending"
        @click="void refreshData()"
      >
        <Spinner v-if="refreshPending" class="mr-2 size-4" data-icon="inline-start" />
        <Icon v-else icon="lucide:refresh-cw" class="mr-2 size-4" data-icon="inline-start" />
        {{ t('settings.environments.actions.refresh') }}
      </DcButton>
    </template>

    <div class="flex min-h-0 w-full flex-1 flex-col gap-4">
      <div
        class="inline-flex w-fit shrink-0 flex-wrap items-center gap-0.5 rounded-lg border border-border bg-muted p-1"
      >
        <DcButton
          variant="ghost"
          size="sm"
          data-testid="environments-active-tab"
          :aria-pressed="currentView === 'active'"
          :class="
            currentView === 'active'
              ? 'h-7 bg-card text-foreground shadow-(--dc-field-shadow) hover:bg-card'
              : 'h-7 text-muted-foreground hover:bg-transparent hover:text-foreground'
          "
          @click="currentView = 'active'"
        >
          {{ t('settings.environments.tabs.active', { count: activeEnvironments.length }) }}
        </DcButton>
        <DcButton
          variant="ghost"
          size="sm"
          data-testid="environments-archived-tab"
          :aria-pressed="currentView === 'archived'"
          :class="
            currentView === 'archived'
              ? 'h-7 bg-card text-foreground shadow-(--dc-field-shadow) hover:bg-card'
              : 'h-7 text-muted-foreground hover:bg-transparent hover:text-foreground'
          "
          @click="currentView = 'archived'"
        >
          {{ t('settings.environments.tabs.archived', { count: archivedEnvironments.length }) }}
        </DcButton>
      </div>

      <div
        v-if="currentView === 'active'"
        class="flex shrink-0 items-center gap-4 border-y border-border py-3"
      >
        <span class="flex items-center gap-3 text-sm font-medium text-foreground">
          <Icon icon="lucide:folder-x" class="size-4 shrink-0 text-muted-foreground" />
          {{ t('settings.environments.actions.showMissing') }}
        </span>
        <div class="ml-auto">
          <Switch
            data-testid="missing-toggle"
            :aria-label="t('settings.environments.actions.showMissing')"
            :model-value="showMissing"
            @update:model-value="showMissing = $event"
          />
        </div>
      </div>

      <div
        data-testid="environments-list"
        class="min-h-0 flex-1 overflow-y-auto overscroll-contain"
      >
        <div
          v-if="currentView === 'active' && visibleActiveEnvironments.length === 0"
          class="px-2 py-6 text-sm text-muted-foreground"
          data-testid="environments-empty"
        >
          {{ t('settings.environments.empty.regular') }}
        </div>

        <draggable
          v-else-if="currentView === 'active'"
          :model-value="visibleActiveEnvironments"
          item-key="path"
          handle=".environment-folder-drag-target"
          :animation="150"
          ghost-class="environment-row-ghost"
          chosen-class="environment-row-chosen"
          :disabled="pageOperationPending || visibleActiveEnvironments.length < 2"
          @update:model-value="handleVisibleActiveReorder"
        >
          <template #item="{ element: environment }">
            <EnvironmentRow
              :environment="environment"
              :default-project-path="defaultProjectPath"
              :view="currentView"
              :can-move-up="canMoveEnvironment(environment, -1)"
              :can-move-down="canMoveEnvironment(environment, 1)"
              :disabled="pageOperationPending"
              :format-date="formatDate"
              @open="handleOpen"
              @set-default="handleSetDefault"
              @clear-default="handleClearDefault"
              @move-top="handleMove(environment, 'top')"
              @move-up="handleMove(environment, 'up')"
              @move-down="handleMove(environment, 'down')"
              @move-bottom="handleMove(environment, 'bottom')"
              @archive="requestEnvironmentAction('archive', environment)"
              @remove="requestEnvironmentAction('remove', environment)"
            />
          </template>
        </draggable>

        <div v-else class="flex flex-col" data-testid="environments-archived-panel">
          <div
            v-if="archivedEnvironments.length === 0"
            class="px-2 py-6 text-sm text-muted-foreground"
            data-testid="environments-archived-empty"
          >
            {{ t('settings.environments.empty.archived') }}
          </div>

          <template v-else>
            <EnvironmentRow
              v-for="environment in archivedEnvironments"
              :key="environment.path"
              :environment="environment"
              :default-project-path="defaultProjectPath"
              view="archived"
              :can-move-up="false"
              :can-move-down="false"
              :disabled="pageOperationPending"
              :format-date="formatDate"
              @open="handleOpen"
              @restore="handleRestore"
              @remove="requestEnvironmentAction('remove', environment)"
            />
          </template>
        </div>
      </div>
    </div>
  </SettingsPageShell>

  <Dialog v-model:open="confirmDialogOpen">
    <DialogContent>
      <DialogHeader>
        <DialogTitle>{{ confirmTitle }}</DialogTitle>
        <DialogDescription>{{ confirmDescription }}</DialogDescription>
      </DialogHeader>
      <DialogFooter>
        <DcButton
          variant="outline"
          :disabled="confirmationPending"
          @click="confirmDialogOpen = false"
        >
          {{ t('common.cancel') }}
        </DcButton>
        <DcButton
          :variant="pendingAction?.type === 'remove' ? 'destructive' : 'default'"
          :disabled="confirmationPending"
          @click="void confirmEnvironmentAction()"
        >
          <Spinner v-if="confirmationPending" class="mr-2 size-4" />
          {{ confirmActionLabel }}
        </DcButton>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>

<script setup lang="ts">
import { computed, defineComponent, h, onMounted, ref, watch, type PropType } from 'vue'
import { useI18n } from 'vue-i18n'
import draggable from 'vuedraggable'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { Switch } from '@shadcn/components/ui/switch'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '@shadcn/components/ui/dialog'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger
} from '@shadcn/components/ui/dropdown-menu'
import { Spinner } from '@shadcn/components/ui/spinner'
import { createProjectClient } from '@api/ProjectClient'
import { useProjectStore } from '@/stores/ui/project'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'
import type { EnvironmentSummary } from '@shared/types/agent-interface'
import SettingsPageShell from './control-center/SettingsPageShell.vue'

type EnvironmentListItem = EnvironmentSummary & {
  isSyntheticDefault?: boolean
}

type EnvironmentView = 'active' | 'archived'
type PendingEnvironmentAction = {
  type: 'archive' | 'remove'
  environment: EnvironmentListItem
}
type MoveTarget = 'top' | 'up' | 'down' | 'bottom'

const { t, locale } = useI18n()
const projectStore = useProjectStore()
const projectClient = createProjectClient()

const showMissing = ref(false)
const syntheticDefaultExists = ref(true)
const currentView = ref<EnvironmentView>('active')
const pendingAction = ref<PendingEnvironmentAction | null>(null)
const pendingPageOperationId = ref<string | null>(null)
const pageOperationPending = computed(() => pendingPageOperationId.value !== null)
const refreshPending = computed(() => pendingPageOperationId.value === 'refresh')
const confirmationPending = ref(false)

const defaultProjectPath = computed(() => projectStore.defaultProjectPath)
const archivedEnvironments = computed<EnvironmentListItem[]>(
  () => projectStore.archivedEnvironments
)
const archivedEnvironmentPaths = computed(
  () => new Set(projectStore.archivedEnvironments.map((environment) => environment.path))
)

const syncSyntheticDefaultExists = async () => {
  const currentPath = defaultProjectPath.value
  if (!currentPath) {
    syntheticDefaultExists.value = true
    return
  }

  const matchedEnvironment = projectStore.environments.find(
    (environment) => environment.path === currentPath
  )
  if (matchedEnvironment) {
    syntheticDefaultExists.value = matchedEnvironment.exists
    return
  }

  try {
    const exists = await projectClient.pathExists(currentPath)
    if (defaultProjectPath.value === currentPath) {
      syntheticDefaultExists.value = exists
    }
  } catch (error) {
    console.warn(
      '[EnvironmentsSettings] Failed to resolve synthetic default path existence:',
      error
    )
    if (defaultProjectPath.value === currentPath) {
      syntheticDefaultExists.value = true
    }
  }
}

const syntheticDefaultEnvironment = computed<EnvironmentListItem | null>(() => {
  if (!defaultProjectPath.value || archivedEnvironmentPaths.value.has(defaultProjectPath.value)) {
    return null
  }

  const matched = projectStore.environments.some(
    (environment) => environment.path === defaultProjectPath.value
  )
  if (matched) {
    return null
  }

  return {
    path: defaultProjectPath.value,
    name: defaultProjectPath.value.split(/[/\\]/).pop() ?? defaultProjectPath.value,
    sessionCount: 0,
    lastUsedAt: 0,
    isTemp: false,
    exists: syntheticDefaultExists.value,
    status: 'active',
    sortOrder: 2147483647,
    archivedAt: null,
    removedAt: null,
    isSyntheticDefault: true
  }
})

const activeEnvironments = computed<EnvironmentListItem[]>(() => [
  ...projectStore.environments,
  ...(syntheticDefaultEnvironment.value ? [syntheticDefaultEnvironment.value] : [])
])

const shouldShowActiveEnvironment = (environment: EnvironmentListItem) =>
  (!environment.isTemp || environment.path === defaultProjectPath.value) &&
  (showMissing.value || environment.exists)

const visibleActiveEnvironments = computed(() =>
  activeEnvironments.value.filter(shouldShowActiveEnvironment)
)

const confirmDialogOpen = computed({
  get: () => pendingAction.value !== null,
  set: (open: boolean) => {
    if (!open) {
      if (confirmationPending.value) {
        return
      }
      pendingAction.value = null
    }
  }
})

const confirmTitle = computed(() => {
  if (pendingAction.value?.type === 'archive') {
    return t('settings.environments.confirm.archiveTitle', {
      name: pendingAction.value.environment.name
    })
  }

  return t('settings.environments.confirm.removeTitle', {
    name: pendingAction.value?.environment.name ?? ''
  })
})

const confirmDescription = computed(() => {
  if (pendingAction.value?.type === 'archive') {
    return t('settings.environments.confirm.archiveDescription')
  }

  return t('settings.environments.confirm.removeDescription')
})

const confirmActionLabel = computed(() =>
  pendingAction.value?.type === 'archive'
    ? t('settings.environments.actions.archive')
    : t('settings.environments.actions.remove')
)

const formatDate = (timestamp: number) => {
  if (!timestamp) {
    return t('settings.environments.meta.never')
  }

  return new Intl.DateTimeFormat(locale.value || undefined, {
    dateStyle: 'medium',
    timeStyle: 'short'
  }).format(new Date(timestamp))
}

const refreshData = async () => {
  await runPageOperation({
    operationId: 'refresh',
    code: 'settings.environments.refresh',
    failureTitle: t('common.error.operationFailed'),
    action: async () => {
      if (!(await projectStore.refreshProjectSnapshot())) {
        throw new Error(projectStore.error ?? 'Project snapshot refresh failed')
      }
    }
  })
}

const getActiveOrderPaths = () => activeEnvironments.value.map((environment) => environment.path)

const reorderActivePaths = async (paths: string[]) => {
  await runPageOperation({
    operationId: 'mutate',
    code: 'settings.environments.reorder',
    failureTitle: t('settings.environments.errors.reorderTitle'),
    action: () => projectStore.reorderEnvironments(paths)
  })
}

const handleVisibleActiveReorder = (nextVisibleEnvironments: EnvironmentListItem[]) => {
  const currentOrder = getActiveOrderPaths()
  const visiblePathSet = new Set(
    visibleActiveEnvironments.value.map((environment) => environment.path)
  )
  const visibleIndexes = currentOrder
    .map((environmentPath, index) => (visiblePathSet.has(environmentPath) ? index : -1))
    .filter((index) => index >= 0)
  const nextVisiblePaths = nextVisibleEnvironments.map((environment) => environment.path)
  const nextOrder = [...currentOrder]

  visibleIndexes.forEach((targetIndex, index) => {
    nextOrder[targetIndex] = nextVisiblePaths[index]
  })

  void reorderActivePaths(nextOrder)
}

const canMoveEnvironment = (environment: EnvironmentListItem, delta: -1 | 1) => {
  const paths = getActiveOrderPaths()
  const index = paths.indexOf(environment.path)
  if (index < 0) {
    return false
  }

  return delta < 0 ? index > 0 : index < paths.length - 1
}

const handleMove = (environment: EnvironmentListItem, target: MoveTarget) => {
  const paths = getActiveOrderPaths()
  const currentIndex = paths.indexOf(environment.path)
  if (currentIndex < 0) {
    return
  }

  const [path] = paths.splice(currentIndex, 1)
  const nextIndex =
    target === 'top'
      ? 0
      : target === 'bottom'
        ? paths.length
        : target === 'up'
          ? Math.max(0, currentIndex - 1)
          : Math.min(paths.length, currentIndex + 1)

  paths.splice(nextIndex, 0, path)
  void reorderActivePaths(paths)
}

const handleOpen = async (path: string) => {
  await runPageOperation({
    operationId: 'open',
    code: 'settings.environments.open',
    failureTitle: t('settings.environments.errors.openTitle'),
    action: () => projectStore.openDirectory(path)
  })
}

const handleSetDefault = async (environment: EnvironmentListItem) => {
  if (!environment.exists) {
    return
  }

  await runPageOperation({
    operationId: 'mutate',
    code: 'settings.environments.setDefault',
    failureTitle: t('common.error.operationFailed'),
    action: () => projectStore.setDefaultProject(environment.path)
  })
}

const handleClearDefault = async () => {
  await runPageOperation({
    operationId: 'mutate',
    code: 'settings.environments.clearDefault',
    failureTitle: t('common.error.operationFailed'),
    action: projectStore.clearDefaultProject
  })
}

const requestEnvironmentAction = (
  type: PendingEnvironmentAction['type'],
  environment: EnvironmentListItem
) => {
  if (pageOperationPending.value || confirmationPending.value) {
    return
  }
  pendingAction.value = { type, environment }
}

const handleRestore = async (environment: EnvironmentListItem) => {
  await runPageOperation({
    operationId: 'mutate',
    code: 'settings.environments.restore',
    failureTitle: t('settings.environments.errors.restoreTitle'),
    action: () => projectStore.restoreEnvironment(environment.path)
  })
}

const confirmEnvironmentAction = async () => {
  const action = pendingAction.value
  if (!action) {
    return
  }

  if (confirmationPending.value) {
    return
  }

  confirmationPending.value = true
  try {
    if (action.type === 'archive') {
      await projectStore.archiveEnvironment(action.environment.path)
    } else {
      await projectStore.removeEnvironment(action.environment.path)
    }
    pendingAction.value = null
  } catch (error) {
    console.error(
      '[EnvironmentsSettings] Failed to apply confirmed action',
      {
        operation: action.type
      },
      error
    )
    notifyRenderer({
      kind: 'error',
      code: `settings.environments.${action.type}.failed`,
      title:
        action.type === 'archive'
          ? t('settings.environments.errors.archiveTitle')
          : t('settings.environments.errors.removeTitle')
    })
  } finally {
    confirmationPending.value = false
  }
}

type PageOperationOptions = Readonly<{
  operationId: string
  code: string
  failureTitle: string
  action: () => Promise<unknown>
}>

const runPageOperation = async ({
  operationId,
  code,
  failureTitle,
  action
}: PageOperationOptions): Promise<boolean> => {
  if (pageOperationPending.value) {
    return false
  }

  pendingPageOperationId.value = operationId
  try {
    await action()
    return true
  } catch (error) {
    console.error(
      '[EnvironmentsSettings] Operation failed',
      {
        code
      },
      error
    )
    notifyRenderer({
      kind: 'error',
      code: `${code}.failed`,
      title: failureTitle
    })
    return false
  } finally {
    pendingPageOperationId.value = null
  }
}

const EnvironmentRow = defineComponent({
  name: 'EnvironmentRow',
  props: {
    environment: {
      type: Object as PropType<EnvironmentListItem>,
      required: true
    },
    defaultProjectPath: {
      type: String as PropType<string | null>,
      default: null
    },
    view: {
      type: String as PropType<EnvironmentView>,
      required: true
    },
    canMoveUp: {
      type: Boolean,
      default: false
    },
    canMoveDown: {
      type: Boolean,
      default: false
    },
    disabled: {
      type: Boolean,
      default: false
    },
    formatDate: {
      type: Function as PropType<(timestamp: number) => string>,
      required: true
    }
  },
  emits: [
    'open',
    'set-default',
    'clear-default',
    'move-top',
    'move-up',
    'move-down',
    'move-bottom',
    'archive',
    'restore',
    'remove'
  ],
  setup(props, { emit }) {
    const isDefault = () => props.environment.path === props.defaultProjectPath
    const metaTimestamp = () =>
      props.view === 'archived' ? (props.environment.archivedAt ?? 0) : props.environment.lastUsedAt
    const folderIdentityAttrs = () =>
      props.view === 'active'
        ? {
            type: 'button',
            disabled: props.disabled,
            class:
              'environment-folder-drag-target flex w-full cursor-grab items-start gap-3 rounded-md text-left active:cursor-grabbing focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
            'aria-label': t('settings.environments.actions.dragTarget', {
              name: props.environment.name
            })
          }
        : {
            class: 'flex w-full items-start gap-3 rounded-md text-left',
            'aria-label': props.environment.name
          }

    return () =>
      h(
        'article',
        {
          class: 'border-b border-border/50 px-2 py-3 last:border-b-0',
          'data-testid': 'environment-row'
        },
        [
          h('div', { class: 'flex flex-col gap-3 md:flex-row md:items-start md:justify-between' }, [
            h('div', { class: 'min-w-0 flex-1' }, [
              h(props.view === 'active' ? 'button' : 'div', folderIdentityAttrs(), [
                h(
                  'span',
                  {
                    class:
                      'mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-muted/30 text-muted-foreground'
                  },
                  [
                    h(Icon, {
                      icon: props.view === 'archived' ? 'lucide:archive' : 'lucide:folder',
                      class: 'h-4 w-4'
                    })
                  ]
                ),
                h('span', { class: 'min-w-0 flex-1' }, [
                  h('span', { class: 'flex flex-wrap items-center gap-2' }, [
                    h(
                      'span',
                      { class: 'text-sm font-medium text-foreground' },
                      props.environment.name
                    ),
                    isDefault()
                      ? h(
                          'span',
                          {
                            class: 'text-xs font-medium text-primary',
                            'data-testid': 'environment-badge-default'
                          },
                          t('settings.environments.badges.default')
                        )
                      : null,
                    !props.environment.exists
                      ? h(
                          'span',
                          { class: 'text-xs text-destructive' },
                          t('settings.environments.badges.missing')
                        )
                      : null,
                    props.environment.isSyntheticDefault
                      ? h(
                          'span',
                          { class: 'text-xs text-muted-foreground' },
                          t('settings.environments.badges.notInHistory')
                        )
                      : null
                  ]),
                  h(
                    'span',
                    { class: 'mt-1 block break-all text-xs text-muted-foreground' },
                    props.environment.path
                  ),
                  h('span', { class: 'mt-1 block text-xs text-muted-foreground' }, [
                    props.view === 'archived'
                      ? t('settings.environments.meta.archivedAt', {
                          value: props.formatDate(metaTimestamp())
                        })
                      : t('settings.environments.meta.sessions', {
                          count: props.environment.sessionCount
                        }),
                    props.view === 'active' ? h('span', { class: 'px-1.5' }, '|') : null,
                    props.view === 'active'
                      ? t('settings.environments.meta.lastUsed', {
                          value: props.formatDate(props.environment.lastUsedAt)
                        })
                      : null
                  ])
                ])
              ])
            ]),
            h('div', { class: 'flex shrink-0 flex-wrap items-center gap-2 md:pl-4' }, [
              h(
                DcButton,
                {
                  variant: 'outline',
                  size: 'sm',
                  disabled: props.disabled,
                  'aria-label': t('settings.environments.actions.open'),
                  onClick: () => emit('open', props.environment.path)
                },
                () => t('settings.environments.actions.open')
              ),
              props.view === 'active'
                ? isDefault()
                  ? h(
                      DcButton,
                      {
                        variant: 'ghost',
                        size: 'sm',
                        disabled: props.disabled,
                        'aria-label': t('settings.environments.actions.clearDefault'),
                        onClick: () => emit('clear-default')
                      },
                      () => t('settings.environments.actions.clearDefault')
                    )
                  : h(
                      DcButton,
                      {
                        variant: 'ghost',
                        size: 'sm',
                        disabled: props.disabled || !props.environment.exists,
                        'aria-label': t('settings.environments.actions.setDefault'),
                        onClick: () => emit('set-default', props.environment)
                      },
                      () => t('settings.environments.actions.setDefault')
                    )
                : h(
                    DcButton,
                    {
                      variant: 'ghost',
                      size: 'sm',
                      disabled: props.disabled,
                      'aria-label': t('settings.environments.actions.restore'),
                      onClick: () => emit('restore', props.environment)
                    },
                    () => t('settings.environments.actions.restore')
                  ),
              h(DropdownMenu, null, () => [
                h(DropdownMenuTrigger, { asChild: true }, () =>
                  h(
                    DcButton,
                    {
                      variant: 'ghost',
                      size: 'icon',
                      class: 'h-8 w-8',
                      disabled: props.disabled,
                      'aria-label': `${t('settings.environments.actions.more')}: ${props.environment.path}`
                    },
                    () => h(Icon, { icon: 'lucide:ellipsis', class: 'h-4 w-4' })
                  )
                ),
                h(DropdownMenuContent, { align: 'end', class: 'w-44' }, () => [
                  props.view === 'active'
                    ? [
                        h(
                          DropdownMenuItem,
                          {
                            disabled: props.disabled || !props.canMoveUp,
                            onSelect: () => emit('move-top')
                          },
                          () => t('settings.environments.actions.moveTop')
                        ),
                        h(
                          DropdownMenuItem,
                          {
                            disabled: props.disabled || !props.canMoveUp,
                            onSelect: () => emit('move-up')
                          },
                          () => t('settings.environments.actions.moveUp')
                        ),
                        h(
                          DropdownMenuItem,
                          {
                            disabled: props.disabled || !props.canMoveDown,
                            onSelect: () => emit('move-down')
                          },
                          () => t('settings.environments.actions.moveDown')
                        ),
                        h(
                          DropdownMenuItem,
                          {
                            disabled: props.disabled || !props.canMoveDown,
                            onSelect: () => emit('move-bottom')
                          },
                          () => t('settings.environments.actions.moveBottom')
                        ),
                        h(DropdownMenuSeparator),
                        h(
                          DropdownMenuItem,
                          {
                            disabled: props.disabled,
                            onSelect: () => emit('archive', props.environment)
                          },
                          () => t('settings.environments.actions.archive')
                        )
                      ]
                    : [
                        h(
                          DropdownMenuItem,
                          {
                            disabled: props.disabled,
                            onSelect: () => emit('restore', props.environment)
                          },
                          () => t('settings.environments.actions.restore')
                        )
                      ],
                  h(DropdownMenuSeparator),
                  h(
                    DropdownMenuItem,
                    {
                      class: 'text-destructive focus:text-destructive',
                      disabled: props.disabled,
                      onSelect: () => emit('remove', props.environment)
                    },
                    () => t('settings.environments.actions.remove')
                  )
                ])
              ])
            ])
          ])
        ]
      )
  }
})

onMounted(() => {
  void refreshData()
})

watch(
  [defaultProjectPath, () => projectStore.environments, () => projectStore.archivedEnvironments],
  () => {
    void syncSyntheticDefaultExists()
  },
  { immediate: true, deep: true }
)
</script>

<style scoped>
:deep(.environment-row-ghost) {
  opacity: 0.45;
}

:deep(.environment-row-chosen) {
  background: hsl(var(--accent) / 0.35);
}
</style>
