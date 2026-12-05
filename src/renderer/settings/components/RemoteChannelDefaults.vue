<template>
  <div class="grid grid-cols-1 gap-4">
    <div class="space-y-2">
      <Label class="text-xs text-muted-foreground">
        {{ t('settings.remote.remoteControl.defaultAgent') }}
      </Label>
      <Select
        :model-value="defaultAgentId"
        @update:model-value="(value) => emit('change', 'defaultAgentId', String(value))"
      >
        <SelectTrigger
          :aria-label="t('settings.remote.remoteControl.defaultAgent')"
          :data-testid="agentSelectTestId"
          class="h-8!"
        >
          <SelectValue :placeholder="t('settings.remote.remoteControl.defaultAgentPlaceholder')" />
        </SelectTrigger>
        <SelectContent>
          <SelectItem v-for="agent in agentOptions" :key="agent.id" :value="agent.id">
            {{ agent.name }}
          </SelectItem>
        </SelectContent>
      </Select>
    </div>
    <div class="space-y-2">
      <Label class="text-xs text-muted-foreground">
        {{ t('settings.remote.remoteControl.defaultWorkdir') }}
      </Label>
      <DropdownMenu>
        <DropdownMenuTrigger as-child>
          <DcButton
            variant="outline"
            size="sm"
            class="h-8 w-full min-w-0 justify-between gap-1.5 px-2.5 text-xs"
            :title="currentPath || t('settings.remote.remoteControl.defaultWorkdirPlaceholder')"
          >
            <div class="flex min-w-0 items-center gap-1.5">
              <Icon icon="lucide:folder" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span class="truncate">{{
                currentPath
                  ? pathLabel(currentPath)
                  : t('settings.remote.remoteControl.defaultWorkdirPlaceholder')
              }}</span>
            </div>
            <Icon icon="lucide:chevron-down" class="h-3 w-3 shrink-0 text-muted-foreground" />
          </DcButton>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" class="w-[20rem]">
          <DropdownMenuItem
            v-for="project in directoryOptions"
            :key="project.path"
            class="gap-2 px-2 py-1.5 text-xs"
            @select="emit('change', 'defaultWorkdir', project.path)"
          >
            <Icon icon="lucide:folder" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
            <div class="min-w-0 flex-1">
              <div class="truncate">{{ project.name }}</div>
              <div class="truncate text-[10px] text-muted-foreground">{{ project.path }}</div>
            </div>
            <Icon
              v-if="currentPath === project.path"
              icon="lucide:check"
              class="h-3.5 w-3.5 shrink-0"
            />
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DcDropdownActionItem
            icon="lucide:folder-open"
            :label="t('common.project.openFolder')"
            class="text-xs"
            @select="emit('pick-workdir')"
          />
          <DcDropdownActionItem
            v-if="defaultWorkdir"
            icon="lucide:x"
            :label="t('common.clear')"
            class="text-xs"
            @select="emit('change', 'defaultWorkdir', '')"
          />
        </DropdownMenuContent>
      </DropdownMenu>
      <p class="text-xs text-muted-foreground">
        {{ t('settings.remote.remoteControl.defaultWorkdirHelper') }}
      </p>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { DcDropdownActionItem } from '@dc-ui/components/dropdown-action-item'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger
} from '@shadcn/components/ui/dropdown-menu'
import { Label } from '@shadcn/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@shadcn/components/ui/select'
import type { Agent, Project } from '@shared/types/agent-interface'
import { resolveAcpAgentAlias } from '@shared/utils/acpAgentAlias'

const props = defineProps<{
  defaultAgentId: string
  defaultWorkdir: string
  agents: Agent[]
  recentProjects: Project[]
  agentSelectTestId?: string
}>()
const emit = defineEmits<{
  change: [field: 'defaultAgentId' | 'defaultWorkdir', value: string]
  'pick-workdir': []
}>()
const { t } = useI18n()
const formatAgentName = (agent: Agent) =>
  agent.type === 'acp' ? `${agent.name} (ACP)` : agent.name
const agentOptions = computed(() => {
  const enabled = props.agents.filter((agent) => agent.enabled)
  const options = enabled.map((agent) => ({ id: agent.id, name: formatAgentName(agent) }))
  const id = props.defaultAgentId
  if (id && !options.some((agent) => agent.id === id)) {
    const match = enabled.find(
      (agent) => resolveAcpAgentAlias(agent.id) === resolveAcpAgentAlias(id)
    )
    options.unshift({ id, name: match ? formatAgentName(match) : id })
  }
  return options
})

const currentPath = computed(() => props.defaultWorkdir?.trim())
const pathLabel = (path: string) => path.split(/[/\\]/).filter(Boolean).pop() || path
const directoryOptions = computed(() => {
  const options = new Map<string, string>()
  if (currentPath.value) options.set(currentPath.value, pathLabel(currentPath.value))
  for (const project of props.recentProjects) {
    const path = project.path?.trim()
    if (path && !options.has(path)) options.set(path, project.name || pathLabel(path))
  }
  return Array.from(options, ([path, name]) => ({ path, name }))
})
</script>
