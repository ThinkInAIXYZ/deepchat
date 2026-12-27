<template>
  <div data-testid="settings-deepchat-agents-page" class="flex h-full w-full">
    <aside class="flex w-[300px] shrink-0 flex-col border-r border-border">
      <div class="flex items-center justify-between gap-3 px-4 py-4">
        <div>
          <div class="text-lg font-semibold">{{ t('settings.deepchatAgents.title') }}</div>
          <div class="text-xs text-muted-foreground">
            {{ t('settings.deepchatAgents.description') }}
          </div>
        </div>
        <DcButton
          data-testid="deepchat-agent-add-button"
          size="sm"
          :disabled="saving"
          @click="startCreate"
        >
          {{ t('common.add') }}
        </DcButton>
      </div>

      <div class="flex-1 space-y-3 overflow-y-auto px-4 pb-4">
        <button
          v-for="agent in sidebarAgents"
          :key="agent.id"
          :data-testid="`deepchat-agent-row-${agent.id}`"
          :disabled="saving"
          class="w-full rounded-2xl border p-4 text-left transition-colors"
          :class="
            selectedAgentId === agent.id
              ? 'border-primary bg-accent/40'
              : 'border-border hover:bg-accent/20'
          "
          @click="selectAgent(agent.id)"
        >
          <div class="flex items-start gap-3">
            <div
              class="flex h-11 w-11 shrink-0 items-center justify-center rounded-2xl border border-border/70 bg-muted/40"
            >
              <AgentAvatar
                :agent="{
                  id: agent.id,
                  name: agent.name,
                  type: 'deepchat',
                  icon: agent.icon,
                  avatar: agent.avatar
                }"
                class-name="h-6 w-6"
                fallback-class-name="rounded-xl"
              />
            </div>
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-2">
                <div class="truncate text-sm font-semibold">{{ agent.name }}</div>
                <DcBadge v-if="agent.protected" variant="secondary">
                  {{ t('settings.deepchatAgents.builtIn') }}
                </DcBadge>
              </div>
              <div class="mt-1 text-xs text-muted-foreground">
                {{ agent.enabled ? t('common.enabled') : t('common.disabled') }}
              </div>
            </div>
          </div>
        </button>
      </div>
    </aside>

    <section class="agent-editor-main min-w-0 flex-1 overflow-y-auto">
      <div
        data-testid="deepchat-agents-sticky-header"
        class="sticky top-0 z-20 border-b border-border/80 bg-background/95 backdrop-blur supports-[backdrop-filter]:bg-background/85"
      >
        <div
          class="agent-header-layout mx-auto flex w-full max-w-5xl flex-col items-stretch justify-between gap-3 px-6 py-4"
        >
          <div class="flex min-w-0 items-center gap-4">
            <div
              class="flex h-14 w-14 shrink-0 items-center justify-center rounded-2xl border border-border/70 bg-muted/40"
            >
              <AgentAvatar
                :agent="previewAgent"
                class-name="h-8 w-8"
                fallback-class-name="rounded-xl"
              />
            </div>
            <div class="min-w-0">
              <div class="text-xl font-semibold">
                {{
                  form.id
                    ? t('settings.deepchatAgents.editTitle')
                    : t('settings.deepchatAgents.createTitle')
                }}
              </div>
              <div class="truncate text-sm text-muted-foreground">
                {{ form.name.trim() || t('settings.deepchatAgents.unnamed') }}
              </div>
            </div>
          </div>

          <div
            class="agent-header-actions flex w-full min-w-0 flex-wrap items-center justify-end gap-2"
          >
            <DcButton variant="outline" :disabled="saving" @click="resetEditor">
              {{ t('common.reset') }}
            </DcButton>
            <DcButton
              v-if="form.id && !form.protected"
              data-testid="deepchat-agent-delete-button"
              variant="destructive"
              :disabled="saving || deleting"
              @click="removeAgent"
            >
              {{ t('common.delete') }}
            </DcButton>
            <DcSubmitButton
              data-testid="deepchat-agent-save-button"
              :status="saveStatus"
              :disabled="!isDirty || !form.name.trim() || invalidCompactionThreshold"
              :aria-busy="saving"
              @click="saveAgent"
            >
              {{ t('common.save') }}
            </DcSubmitButton>
          </div>
          <span role="status" class="sr-only" aria-atomic="true">{{ saveAnnouncement }}</span>
          <DcInlineError v-if="saveError" :error="saveError" class="mt-2" />
        </div>
      </div>

      <div
        data-testid="deepchat-agent-editor-content"
        class="mx-auto flex w-full max-w-5xl flex-col gap-6 px-6 py-6"
        :inert="saving ? true : undefined"
        :aria-busy="saving"
      >
        <section class="grid gap-4 rounded-2xl border border-border p-5 md:grid-cols-2">
          <label ref="agentNameField" class="space-y-2">
            <div class="text-sm font-medium">{{ t('settings.deepchatAgents.name') }}</div>
            <Input
              data-testid="deepchat-agent-name-input"
              v-model="form.name"
              :placeholder="t('settings.deepchatAgents.namePlaceholder')"
            />
          </label>
          <label class="space-y-2">
            <div class="text-sm font-medium">{{ t('settings.deepchatAgents.enabledLabel') }}</div>
            <div
              class="flex h-10 items-center justify-between rounded-lg border border-border px-3"
            >
              <span class="text-sm text-muted-foreground">
                {{ form.enabled ? t('common.enabled') : t('common.disabled') }}
              </span>
              <Switch :model-value="form.enabled" @update:model-value="form.enabled = $event" />
            </div>
          </label>
          <label class="space-y-2 md:col-span-2">
            <div class="text-sm font-medium">
              {{ t('settings.deepchatAgents.descriptionLabel') }}
            </div>
            <Textarea
              data-testid="deepchat-agent-description-input"
              v-model="form.description"
              class="min-h-[84px]"
              :placeholder="t('settings.deepchatAgents.descriptionPlaceholder')"
            />
          </label>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="text-sm font-semibold">{{ t('settings.deepchatAgents.avatarTitle') }}</div>
          <div class="grid gap-3 md:grid-cols-3">
            <button
              v-for="option in avatarKindOptions"
              :key="option.value"
              class="rounded-xl border px-4 py-3 text-left"
              :class="
                form.avatarKind === option.value
                  ? 'border-primary bg-accent/40'
                  : 'border-border hover:bg-accent/20'
              "
              @click="form.avatarKind = option.value"
            >
              <div class="text-sm font-medium">{{ option.label }}</div>
              <div class="mt-1 text-xs text-muted-foreground">{{ option.description }}</div>
            </button>
          </div>

          <div v-if="form.avatarKind === 'lucide'" class="grid gap-4 md:grid-cols-2">
            <label class="space-y-2 md:col-span-2">
              <div class="text-sm font-medium">{{ t('settings.deepchatAgents.lucideIcon') }}</div>
              <Input v-model="form.lucideIcon" placeholder="bot" />
            </label>
            <div class="flex flex-wrap gap-2 md:col-span-2">
              <DcButton
                v-for="iconName in lucideIcons"
                :key="iconName"
                size="sm"
                variant="outline"
                class="gap-2"
                @click="form.lucideIcon = iconName"
              >
                <Icon :icon="`lucide:${iconName}`" class="h-4 w-4" />
                <span>{{ iconName }}</span>
              </DcButton>
            </div>
            <label class="space-y-2">
              <div class="text-sm font-medium">{{ t('settings.deepchatAgents.lightColor') }}</div>
              <div class="flex items-center gap-3 rounded-lg border border-border px-3 py-2">
                <input v-model="form.lightColor" type="color" class="h-8 w-10 shrink-0" />
                <Input v-model="form.lightColor" />
              </div>
            </label>
            <label class="space-y-2">
              <div class="text-sm font-medium">{{ t('settings.deepchatAgents.darkColor') }}</div>
              <div class="flex items-center gap-3 rounded-lg border border-border px-3 py-2">
                <input v-model="form.darkColor" type="color" class="h-8 w-10 shrink-0" />
                <Input v-model="form.darkColor" />
              </div>
            </label>
          </div>

          <div v-else-if="form.avatarKind === 'monogram'" class="grid gap-4 md:grid-cols-2">
            <label class="space-y-2">
              <div class="text-sm font-medium">{{ t('settings.deepchatAgents.monogramText') }}</div>
              <Input
                v-model="form.monogramText"
                :placeholder="t('settings.deepchatAgents.monogramPlaceholder')"
              />
            </label>
            <label class="space-y-2">
              <div class="text-sm font-medium">
                {{ t('settings.deepchatAgents.backgroundColor') }}
              </div>
              <div class="flex items-center gap-3 rounded-lg border border-border px-3 py-2">
                <input
                  v-model="form.monogramBackgroundColor"
                  type="color"
                  class="h-8 w-10 shrink-0"
                />
                <Input v-model="form.monogramBackgroundColor" />
              </div>
            </label>
          </div>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="text-sm font-semibold">{{ t('settings.deepchatAgents.modelsTitle') }}</div>
          <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
            <div v-for="field in modelFields" :key="field.key" class="space-y-1.5">
              <div class="text-[11px] font-medium text-muted-foreground">{{ field.label }}</div>
              <Popover v-model:open="field.open.value">
                <PopoverTrigger as-child>
                  <DcButton
                    variant="outline"
                    size="sm"
                    class="h-8 w-full min-w-0 justify-between gap-1.5 rounded-lg px-2.5 text-xs"
                  >
                    <div class="flex min-w-0 items-center gap-1.5">
                      <ModelIcon
                        v-if="getModelIconId(field.key)"
                        :model-id="getModelIconId(field.key)"
                        custom-class="h-3.5 w-3.5 shrink-0"
                      />
                      <Icon
                        v-else
                        icon="lucide:box"
                        class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                      />
                      <span class="truncate">{{ getModelLabel(field.key) }}</span>
                    </div>
                    <Icon
                      icon="lucide:chevron-down"
                      class="h-3 w-3 shrink-0 text-muted-foreground"
                    />
                  </DcButton>
                </PopoverTrigger>
                <PopoverContent
                  class="w-[320px] p-0"
                  align="start"
                  @open-auto-focus="(event) => handleModelPopoverOpenAutoFocus(field.key, event)"
                >
                  <div class="flex items-center justify-between border-b px-3 py-2">
                    <div class="text-sm font-medium">{{ field.label }}</div>
                    <DcButton
                      v-if="form[field.key]"
                      variant="ghost"
                      size="sm"
                      class="h-7 px-2 text-xs"
                      @click="clearModel(field.key)"
                    >
                      {{ t('common.clear') }}
                    </DcButton>
                  </div>
                  <ModelSelect
                    :ref="(el) => setModelSelectRef(field.key, el)"
                    :exclude-providers="['acp']"
                    :respect-chat-mode="false"
                    :type="getModelSelectTypes(field.key)"
                    :vision-only="field.key === 'visionModel'"
                    @update:model="(model, providerId) => selectModel(field.key, model, providerId)"
                  />
                </PopoverContent>
              </Popover>
              <div v-if="field.key === 'judgmentModel'" class="text-[11px] text-muted-foreground">
                {{ t('settings.deepchatAgents.judgmentModelDesc') }}
              </div>
            </div>

            <div class="space-y-1.5">
              <div class="text-[11px] font-medium text-muted-foreground">
                {{ t('settings.deepchatAgents.defaultProjectPath') }}
              </div>
              <DropdownMenu>
                <DropdownMenuTrigger as-child>
                  <DcButton
                    variant="outline"
                    size="sm"
                    class="h-8 w-full min-w-0 justify-between gap-1.5 rounded-lg px-2.5 text-xs"
                    :title="defaultProjectPathTitle"
                  >
                    <div class="flex min-w-0 items-center gap-1.5">
                      <Icon
                        icon="lucide:folder"
                        class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                      />
                      <span class="truncate">{{ defaultProjectPathLabel }}</span>
                    </div>
                    <Icon
                      icon="lucide:chevron-down"
                      class="h-3 w-3 shrink-0 text-muted-foreground"
                    />
                  </DcButton>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start" class="w-[20rem]">
                  <DropdownMenuItem
                    v-for="project in directoryOptions"
                    :key="project.path"
                    class="gap-2 px-2 py-1.5 text-xs"
                    @select="selectDefaultProjectPath(project.path)"
                  >
                    <Icon icon="lucide:folder" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                    <div class="min-w-0 flex-1">
                      <div class="truncate">{{ project.name }}</div>
                      <div class="truncate text-[10px] text-muted-foreground">
                        {{ project.path }}
                      </div>
                    </div>
                    <Icon
                      v-if="normalizePath(form.defaultProjectPath) === project.path"
                      icon="lucide:check"
                      class="h-3.5 w-3.5 shrink-0"
                    />
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DcDropdownActionItem
                    icon="lucide:folder-open"
                    :label="t('common.project.openFolder')"
                    class="text-xs"
                    @select="pickDefaultProjectPath"
                  />
                  <DcDropdownActionItem
                    v-if="form.defaultProjectPath"
                    icon="lucide:x"
                    :label="t('common.clear')"
                    class="text-xs"
                    @select="clearDefaultProjectPath"
                  />
                </DropdownMenuContent>
              </DropdownMenu>
            </div>

            <div class="space-y-1.5">
              <div class="text-[11px] font-medium text-muted-foreground">
                {{ t('settings.deepchatAgents.permissionMode') }}
              </div>
              <DropdownMenu>
                <DropdownMenuTrigger as-child>
                  <DcButton
                    variant="outline"
                    size="sm"
                    :class="[
                      'h-8 w-full min-w-0 justify-between gap-1.5 rounded-lg px-2.5 text-xs',
                      form.permissionMode === 'full_access'
                        ? 'text-orange-500 hover:text-orange-600'
                        : 'text-muted-foreground hover:text-foreground'
                    ]"
                  >
                    <div class="flex min-w-0 items-center gap-1.5">
                      <Icon :icon="permissionIcon" class="h-3.5 w-3.5 shrink-0" />
                      <span class="truncate">{{ permissionModeLabel }}</span>
                    </div>
                    <Icon
                      icon="lucide:chevron-down"
                      class="h-3 w-3 shrink-0 text-muted-foreground"
                    />
                  </DcButton>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start" class="min-w-48">
                  <DropdownMenuItem
                    v-for="option in permissionOptions"
                    :key="option.value"
                    class="gap-2 px-2 py-1.5 text-xs"
                    @select="form.permissionMode = option.value"
                  >
                    <Icon :icon="option.icon" :class="['h-3.5 w-3.5 shrink-0', option.iconClass]" />
                    <span class="flex-1">{{ option.label }}</span>
                    <Icon
                      v-if="form.permissionMode === option.value"
                      icon="lucide:check"
                      class="h-3.5 w-3.5 shrink-0"
                    />
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>

            <div class="space-y-1.5">
              <div class="text-[11px] font-medium text-muted-foreground">
                {{ t('settings.deepchatAgents.defaultToolMode') }}
              </div>
              <DropdownMenu>
                <DropdownMenuTrigger as-child>
                  <DcButton
                    variant="outline"
                    size="sm"
                    class="h-8 w-full min-w-0 justify-between gap-1.5 rounded-lg px-2.5 text-xs"
                  >
                    <div class="flex min-w-0 items-center gap-1.5">
                      <Icon :icon="selectedToolModeOption.icon" class="h-3.5 w-3.5 shrink-0" />
                      <span class="truncate">{{ selectedToolModeOption.label }}</span>
                    </div>
                    <Icon
                      icon="lucide:chevron-down"
                      class="h-3 w-3 shrink-0 text-muted-foreground"
                    />
                  </DcButton>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start" class="w-72">
                  <template
                    v-for="(option, index) in toolModeOptions"
                    :key="option.value ?? 'model-default'"
                  >
                    <DropdownMenuSeparator v-if="index === 1" />
                    <DropdownMenuItem
                      class="items-start gap-2 px-2 py-1.5 text-xs"
                      @select="form.defaultToolMode = option.value"
                    >
                      <Icon :icon="option.icon" class="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      <div class="min-w-0 flex-1">
                        <div>{{ option.label }}</div>
                        <div class="text-[11px] text-muted-foreground">
                          {{ option.description }}
                        </div>
                      </div>
                      <Icon
                        v-if="form.defaultToolMode === option.value"
                        icon="lucide:check"
                        class="mt-0.5 h-3.5 w-3.5 shrink-0"
                      />
                    </DropdownMenuItem>
                  </template>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="space-y-2">
            <div class="flex items-center justify-between gap-3">
              <div class="text-sm font-medium">{{ t('settings.deepchatAgents.systemPrompt') }}</div>
              <DcButton variant="outline" size="sm" class="gap-2" @click="openSystemPromptPicker">
                <Icon icon="lucide:library-big" class="h-4 w-4" />
                <span>{{ t('promptSetting.selectSystemPrompt') }}</span>
              </DcButton>
            </div>
            <Textarea
              v-model="form.systemPrompt"
              class="min-h-[140px] font-mono text-xs"
              :placeholder="t('settings.deepchatAgents.systemPromptPlaceholder')"
            />
          </div>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="flex items-center justify-between gap-3">
            <div>
              <div class="text-sm font-semibold">
                {{ t('settings.deepchatAgents.subagentsTitle') }}
              </div>
              <div class="text-xs text-muted-foreground">
                {{ t('settings.deepchatAgents.subagentsDescription') }}
              </div>
            </div>
            <Switch
              :model-value="form.subagentEnabled"
              :aria-label="t('settings.deepchatAgents.subagentsEnabled')"
              @update:model-value="setSubagentEnabled"
            />
          </div>

          <div class="flex items-center justify-between gap-3 border-y border-border py-4">
            <div class="space-y-1">
              <label
                for="deepchat-agent-default-proactive"
                class="text-sm font-medium"
                :class="{ 'text-muted-foreground': !form.subagentEnabled }"
              >
                {{ t('settings.deepchatAgents.defaultProactiveCollaboration') }}
              </label>
              <p
                id="deepchat-agent-default-proactive-description"
                class="text-xs text-muted-foreground"
              >
                {{
                  form.subagentEnabled
                    ? t('settings.deepchatAgents.defaultProactiveCollaborationDescription')
                    : t('chat.orchestration.proactive.reasons.subagents_disabled')
                }}
              </p>
              <p id="deepchat-agent-default-proactive-scope" class="text-xs text-muted-foreground">
                {{ t('settings.deepchatAgents.defaultProactiveCollaborationScope') }}
              </p>
            </div>
            <Switch
              id="deepchat-agent-default-proactive"
              :model-value="form.defaultOrchestrationPolicy === 'proactive'"
              :disabled="!form.subagentEnabled"
              aria-describedby="deepchat-agent-default-proactive-description deepchat-agent-default-proactive-scope"
              @update:model-value="
                form.defaultOrchestrationPolicy = $event ? 'proactive' : 'explicit'
              "
            />
          </div>

          <div class="space-y-3">
            <div
              v-for="(slot, index) in form.subagents"
              :key="slot.id"
              class="rounded-xl border border-border p-4"
            >
              <div class="flex items-center justify-between gap-3">
                <div
                  class="text-xs font-semibold uppercase tracking-[0.08em] text-muted-foreground"
                >
                  {{ slot.id }}
                </div>
                <DcButton
                  variant="ghost"
                  size="sm"
                  class="h-7 px-2 text-xs"
                  :disabled="form.subagentEnabled && form.subagents.length <= 1"
                  @click="removeSubagentSlot(index)"
                >
                  {{ t('common.delete') }}
                </DcButton>
              </div>

              <div class="mt-4 grid gap-4 md:grid-cols-2">
                <label class="space-y-2">
                  <div class="text-sm font-medium">
                    {{ t('settings.deepchatAgents.subagentTargetAgentLabel') }}
                  </div>
                  <select
                    :value="getSubagentTargetValue(slot)"
                    class="flex h-10 w-full rounded-lg border border-border bg-background px-3 text-sm"
                    @change="handleSubagentTargetChange(slot, $event)"
                  >
                    <option
                      v-for="agentOption in subagentTargetOptions"
                      :key="agentOption.value"
                      :value="agentOption.value"
                    >
                      {{ agentOption.label }}
                    </option>
                  </select>
                </label>

                <label class="space-y-2">
                  <div class="text-sm font-medium">
                    {{ t('settings.deepchatAgents.subagentDisplayName') }}
                  </div>
                  <Input v-model="slot.displayName" />
                </label>

                <label class="space-y-2 md:col-span-2">
                  <div class="text-sm font-medium">
                    {{ t('settings.deepchatAgents.subagentDescription') }}
                  </div>
                  <Textarea v-model="slot.description" class="min-h-[72px]" />
                </label>
              </div>
            </div>

            <div class="flex items-center justify-between gap-3 text-xs text-muted-foreground">
              <span>
                {{
                  t('settings.deepchatAgents.subagentLimit', {
                    count: form.subagents.length,
                    max: subagentSlotLimit
                  })
                }}
              </span>
              <DcButton
                size="sm"
                variant="outline"
                :disabled="form.subagents.length >= subagentSlotLimit"
                @click="addSubagentSlot"
              >
                {{ t('settings.deepchatAgents.addSubagentSlot') }}
              </DcButton>
            </div>
          </div>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="text-sm font-semibold">{{ t('settings.deepchatAgents.toolsTitle') }}</div>
          <div
            v-if="groupedTools.length === 0"
            class="rounded-lg border border-dashed px-3 py-3 text-xs text-muted-foreground"
          >
            {{ t('chat.input.tools.builtinEmpty') }}
          </div>

          <div v-else class="space-y-4">
            <div v-for="group in groupedTools" :key="group.name" class="space-y-2">
              <div class="flex items-center justify-between gap-3">
                <div class="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
                  {{ group.label }}
                </div>
                <Switch
                  :model-value="isGroupEnabled(group)"
                  :aria-label="group.label"
                  @update:model-value="(value) => setGroupEnabled(group, value)"
                />
              </div>

              <div class="flex flex-wrap gap-2">
                <DcButton
                  v-for="tool in group.tools"
                  :key="tool.function.name"
                  type="button"
                  :variant="isToolEnabled(tool.function.name) ? 'default' : 'outline'"
                  size="sm"
                  class="h-10 rounded-xl border px-4 text-sm shadow-none transition-colors"
                  :class="
                    isToolEnabled(tool.function.name)
                      ? 'border-primary'
                      : 'border-border bg-background text-foreground hover:bg-muted'
                  "
                  @click="toggleTool(tool.function.name)"
                >
                  {{ tool.function.name }}
                </DcButton>
              </div>
            </div>
          </div>

          <Collapsible v-model:open="outputLimitsOpen" class="rounded-xl border border-border/70">
            <CollapsibleTrigger
              data-testid="agent-output-limits-trigger"
              class="flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left"
            >
              <span>
                <span class="block text-sm font-medium">
                  {{ t('settings.deepchatAgents.outputLimitsTitle') }}
                </span>
                <span class="mt-0.5 block text-xs text-muted-foreground">
                  {{ t('settings.deepchatAgents.outputLimitsDescription') }}
                </span>
              </span>
              <Icon
                :icon="outputLimitsOpen ? 'lucide:chevron-up' : 'lucide:chevron-down'"
                class="h-4 w-4 shrink-0 text-muted-foreground"
              />
            </CollapsibleTrigger>

            <CollapsibleContent class="space-y-4 border-t border-border/70 p-3">
              <div class="flex items-start justify-between gap-3">
                <p class="text-xs text-muted-foreground">
                  {{ t('settings.deepchatAgents.outputLimitsSafetyHint') }}
                </p>
                <DcButton
                  type="button"
                  variant="ghost"
                  size="sm"
                  class="h-7 shrink-0 px-2 text-xs"
                  data-testid="agent-output-limits-reset"
                  @click="resetOutputLimits"
                >
                  {{ t('settings.deepchatAgents.outputLimitsReset') }}
                </DcButton>
              </div>

              <div class="grid gap-4 md:grid-cols-3">
                <label class="space-y-2">
                  <span class="block text-sm font-medium">
                    {{ t('settings.deepchatAgents.outputLimitsReadFile') }}
                  </span>
                  <InputGroup>
                    <InputGroupInput
                      v-model="form.readFileAutoTruncateChars"
                      data-testid="read-file-auto-truncate-chars-input"
                      type="number"
                      :min="AGENT_OUTPUT_LIMIT_MIN_CHARS"
                      :max="AGENT_OUTPUT_LIMIT_MAX_CHARS"
                      step="1"
                      aria-describedby="read-file-auto-truncate-chars-hint"
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupText data-testid="agent-output-limit-unit">
                        {{ t('settings.common.charactersUnit') }}
                      </InputGroupText>
                    </InputGroupAddon>
                  </InputGroup>
                  <span
                    id="read-file-auto-truncate-chars-hint"
                    class="block text-[11px] text-muted-foreground"
                  >
                    {{ t('settings.deepchatAgents.outputLimitsReadFileHint') }}
                  </span>
                </label>

                <label class="space-y-2">
                  <span class="block text-sm font-medium">
                    {{ t('settings.deepchatAgents.outputLimitsTool') }}
                  </span>
                  <InputGroup>
                    <InputGroupInput
                      v-model="form.toolOutputInlineChars"
                      data-testid="tool-output-inline-chars-input"
                      type="number"
                      :min="AGENT_OUTPUT_LIMIT_MIN_CHARS"
                      :max="AGENT_OUTPUT_LIMIT_MAX_CHARS"
                      step="1"
                      aria-describedby="tool-output-inline-chars-hint"
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupText data-testid="agent-output-limit-unit">
                        {{ t('settings.common.charactersUnit') }}
                      </InputGroupText>
                    </InputGroupAddon>
                  </InputGroup>
                  <span
                    id="tool-output-inline-chars-hint"
                    class="block text-[11px] text-muted-foreground"
                  >
                    {{ t('settings.deepchatAgents.outputLimitsToolHint') }}
                  </span>
                </label>

                <label class="space-y-2">
                  <span class="block text-sm font-medium">
                    {{ t('settings.deepchatAgents.outputLimitsCommand') }}
                  </span>
                  <InputGroup>
                    <InputGroupInput
                      v-model="form.commandOutputInlineChars"
                      data-testid="command-output-inline-chars-input"
                      type="number"
                      :min="AGENT_OUTPUT_LIMIT_MIN_CHARS"
                      :max="AGENT_OUTPUT_LIMIT_MAX_CHARS"
                      step="1"
                      aria-describedby="command-output-inline-chars-hint"
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupText data-testid="agent-output-limit-unit">
                        {{ t('settings.common.charactersUnit') }}
                      </InputGroupText>
                    </InputGroupAddon>
                  </InputGroup>
                  <span
                    id="command-output-inline-chars-hint"
                    class="block text-[11px] text-muted-foreground"
                  >
                    {{ t('settings.deepchatAgents.outputLimitsCommandHint') }}
                  </span>
                </label>
              </div>
            </CollapsibleContent>
          </Collapsible>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="text-sm font-semibold">
            {{ t('settings.deepchatAgents.compactionTitle') }}
          </div>

          <div class="grid gap-4 md:grid-cols-2">
            <label class="space-y-2">
              <div class="text-sm font-medium">
                {{ `${t('settings.deepchatAgents.compactionThreshold')} (%)` }}
              </div>
              <Input
                v-model="form.autoCompactionTriggerThreshold"
                data-testid="auto-compaction-trigger-threshold-input"
                type="number"
                :min="thresholdMin"
                :max="thresholdMax"
                step="any"
                required
                :aria-invalid="invalidCompactionThreshold"
                aria-describedby="auto-compaction-trigger-threshold-range auto-compaction-trigger-threshold-hint"
              />
              <span
                id="auto-compaction-trigger-threshold-range"
                class="block text-xs"
                :class="invalidCompactionThreshold ? 'text-destructive' : 'text-muted-foreground'"
                aria-live="polite"
              >
                {{
                  t('settings.model.modelConfig.thinkingBudget.range', {
                    min: thresholdMin,
                    max: thresholdMax
                  })
                }}
              </span>
              <span
                id="auto-compaction-trigger-threshold-hint"
                class="block text-[11px] text-muted-foreground"
              >
                {{ t('settings.deepchatAgents.compactionDescription') }}
              </span>
            </label>
          </div>
        </section>

        <section class="space-y-4 rounded-2xl border border-border p-5">
          <div class="flex items-center justify-between gap-3">
            <div>
              <div class="text-sm font-semibold">
                {{ t('settings.deepchatAgents.memoryTitle') }}
              </div>
              <p class="mt-1 text-xs text-muted-foreground">
                {{ t('settings.deepchatAgents.memoryDescription') }}
              </p>
            </div>
            <Switch
              :model-value="form.memoryEnabled"
              :aria-label="t('settings.deepchatAgents.memoryEnabled')"
              @update:model-value="setMemoryEnabled"
            />
          </div>

          <div
            v-if="form.memoryEnabled && form.id && form.id !== DRAFT_AGENT_ID"
            class="space-y-1.5"
          >
            <DcButton
              variant="outline"
              size="sm"
              class="h-8 gap-1.5 rounded-lg text-xs"
              @click="openMemorySettings"
            >
              <Icon icon="lucide:brain" class="h-3.5 w-3.5" />
              {{ t('settings.deepchatAgents.memoryManageLink') }}
            </DcButton>
            <p class="text-[11px] text-muted-foreground">
              {{ t('settings.deepchatAgents.memoryManageLinkHint') }}
            </p>
          </div>
        </section>
      </div>
    </section>

    <Dialog
      :open="systemPromptDialogOpen"
      @update:open="(value) => (systemPromptDialogOpen = value)"
    >
      <DialogContent class="sm:max-w-[640px]">
        <DialogHeader class="text-left">
          <DialogTitle>{{ t('promptSetting.selectSystemPrompt') }}</DialogTitle>
        </DialogHeader>

        <div v-if="loadingSystemPrompts" class="py-8 text-center text-sm text-muted-foreground">
          {{ t('common.loading') }}
        </div>

        <div v-else class="max-h-[420px] space-y-2 overflow-y-auto pr-1">
          <button
            v-for="prompt in systemPromptTemplates"
            :key="prompt.id"
            type="button"
            class="w-full rounded-xl border border-border px-4 py-3 text-left transition-colors hover:bg-accent/20"
            @click="applySystemPromptTemplate(prompt)"
          >
            <div class="text-sm font-medium">{{ prompt.name }}</div>
            <div
              class="mt-1 max-h-14 overflow-hidden whitespace-pre-wrap text-xs text-muted-foreground"
            >
              {{ prompt.content }}
            </div>
          </button>
        </div>
      </DialogContent>
    </Dialog>

    <AgentTransferDialog
      v-model:open="transferDialogOpen"
      mode="delete-agent"
      :source-agent-id="pendingDeleteAgent?.id ?? ''"
      :source-agent-name="pendingDeleteAgent?.name ?? ''"
      :agents="transferAgents"
      :impact="transferImpact"
      :loading="transferDialogLoading"
      :busy="transferDialogBusy"
      :error="transferDialogError"
      @confirm-move="handleDeleteAgentWithMove"
      @confirm-delete="handleDeleteAgentWithSessions"
    />
  </div>
</template>

<script setup lang="ts">
import {
  AUTO_COMPACTION_TRIGGER_THRESHOLD_MIN as thresholdMin,
  AUTO_COMPACTION_TRIGGER_THRESHOLD_MAX as thresholdMax,
  resolveAutoCompactionTriggerPercent
} from '@shared/autoCompaction'
import { dimDisabledTools } from '@shared/lib/nativeToolPreferences'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { DcBadge } from '@dc-ui/components/badge'
import { DcInlineError } from '@dc-ui/components/inline-error'
import { DcSubmitButton, useDcFormSubmit } from '@dc-ui/components/form'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger
} from '@shadcn/components/ui/dropdown-menu'
import { DcDropdownActionItem } from '@dc-ui/components/dropdown-action-item'
import { Input } from '@shadcn/components/ui/input'
import {
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
  InputGroupText
} from '@shadcn/components/ui/input-group'
import { Textarea } from '@shadcn/components/ui/textarea'
import { Switch } from '@shadcn/components/ui/switch'
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger
} from '@shadcn/components/ui/collapsible'
import { Popover, PopoverContent, PopoverTrigger } from '@shadcn/components/ui/popover'
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@shadcn/components/ui/dialog'
import { useRouter } from 'vue-router'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'
import AgentTransferDialog from '@/components/agent/AgentTransferDialog.vue'
import ModelSelect from '@/components/ModelSelect.vue'
import AgentAvatar from '@/components/icons/AgentAvatar.vue'
import ModelIcon from '@/components/icons/ModelIcon.vue'
import { createConfigClient } from '@api/ConfigClient'
import { createProjectClient } from '@api/ProjectClient'
import { createSessionClient } from '@api/SessionClient'
import { createToolClient } from '@api/ToolClient'
import { useModelStore } from '@/stores/modelStore'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'
import { ModelType } from '@shared/model'
import { DEFAULT_DISABLED_AGENT_TOOLS } from '@shared/agentTools'
import {
  normalizeOrchestrationPolicy,
  type OrchestrationPolicy
} from '@shared/orchestration/policy'
import {
  normalizeToolModeOverride,
  AVAILABLE_TOOL_MODES,
  type ToolMode,
  type ToolModeOverride
} from '@shared/toolMode'
import type { MCPToolDefinition } from '@shared/types/core/mcp'
import type {
  Agent,
  AgentAvatar as AgentAvatarValue,
  AgentTransferImpact,
  CreateDeepChatAgentInput,
  DeepChatAgentConfig,
  DeepChatAgentModelSelection,
  DeepChatSubagentSlot,
  PermissionMode,
  Project,
  UpdateDeepChatAgentInput
} from '@shared/types/agent-interface'
import type { SystemPrompt } from '@shared/types/prompt'
import type { RENDERER_MODEL_META } from '@shared/types/provider'
import {
  DEEPCHAT_SUBAGENT_SLOT_LIMIT,
  createDefaultDeepChatSubagentSlots,
  normalizeDeepChatSubagentSlots
} from '@shared/lib/deepchatSubagents'
import {
  AGENT_OUTPUT_LIMIT_MAX_CHARS,
  AGENT_OUTPUT_LIMIT_MIN_CHARS,
  DEFAULT_AGENT_OUTPUT_LIMITS
} from '@shared/lib/agentOutputLimits'
import { settingsLeaveGuard } from '../services/settingsLeaveGuard'

type ModelKey =
  | 'chatModel'
  | 'assistantModel'
  | 'judgmentModel'
  | 'visionModel'
  | 'imageGenerationModel'
type AvatarKind = 'default' | 'lucide' | 'monogram'
type EditableModel = { providerId: string; modelId: string } | null
type SidebarAgentItem = {
  id: string
  name: string
  enabled: boolean
  protected: boolean
  avatar: AgentAvatarValue | null
  icon?: string
}
type SelectOption = {
  value: string
  label: string
}
type EditableSubagentSlot = DeepChatSubagentSlot
type ToolGroup = {
  name: string
  label: string
  tools: MCPToolDefinition[]
}
type EditableNumberValue = string | number
type FormState = {
  id: string | null
  protected: boolean
  name: string
  enabled: boolean
  description: string
  avatarKind: AvatarKind
  lucideIcon: string
  lightColor: string
  darkColor: string
  monogramText: string
  monogramBackgroundColor: string
  chatModel: EditableModel
  assistantModel: EditableModel
  judgmentModel: EditableModel
  visionModel: EditableModel
  imageGenerationModel: EditableModel
  defaultProjectPath: string
  systemPrompt: string
  permissionMode: PermissionMode
  defaultToolMode: ToolModeOverride
  subagentEnabled: boolean
  defaultOrchestrationPolicy: OrchestrationPolicy
  subagents: EditableSubagentSlot[]
  disabledAgentTools: string[]
  autoCompactionEnabled: boolean
  autoCompactionTriggerThreshold: EditableNumberValue
  autoCompactionRetainRecentPairs: EditableNumberValue
  readFileAutoTruncateChars: EditableNumberValue
  toolOutputInlineChars: EditableNumberValue
  commandOutputInlineChars: EditableNumberValue
  memoryEnabled: boolean
}

const LUCIDE_ICONS = ['bot', 'sparkles', 'brain', 'code', 'book-open', 'pen-tool', 'rocket']
const DRAFT_AGENT_ID = '__draft_deepchat_agent__'
const CURRENT_SUBAGENT_TARGET = '__current_agent__'
const AUTO_COMPACTION_RETAIN_RECENT_PAIRS_DEFAULT = 2
const AUTO_COMPACTION_RETAIN_RECENT_PAIRS_MIN = 1
const AUTO_COMPACTION_RETAIN_RECENT_PAIRS_MAX = 10
const CONFIG_DIFF_KEYS: readonly (keyof DeepChatAgentConfig)[] = [
  'defaultModelPreset',
  'assistantModel',
  'judgmentModel',
  'visionModel',
  'imageGenerationModel',
  'defaultProjectPath',
  'systemPrompt',
  'permissionMode',
  'defaultToolMode',
  'subagentEnabled',
  'defaultOrchestrationPolicy',
  'subagents',
  'disabledAgentTools',
  'autoCompactionEnabled',
  'autoCompactionTriggerThreshold',
  'autoCompactionRetainRecentPairs',
  'readFileAutoTruncateChars',
  'toolOutputInlineChars',
  'commandOutputInlineChars',
  'memoryEnabled'
]
const GROUP_ORDER = [
  'agent-filesystem',
  'agent-core',
  'agent-image-generation',
  'agent-skills',
  'deepchat-settings',
  'yobrowser'
]
const { t } = useI18n()
const router = useRouter()
const configClient = createConfigClient()
const projectClient = createProjectClient()
const toolClient = createToolClient()
const modelStore = useModelStore()
const uiSettingsStore = useUiSettingsStore()
const subagentSlotLimit = DEEPCHAT_SUBAGENT_SLOT_LIMIT

const allAgents = ref<Agent[]>([])
const tools = ref<MCPToolDefinition[]>([])
const recentProjects = ref<Project[]>([])
const saveError = ref<string | null>(null)
const { status: saveStatus, run: runSave } = useDcFormSubmit()
const saving = computed(() => saveStatus.value === 'submitting')
const agentNameField = ref<HTMLElement | null>(null)
const saveAnnouncement = computed(() => {
  if (saveStatus.value === 'submitting') return t('settings.deepchatAgents.saveFeedback.saving')
  if (saveStatus.value === 'success') return t('settings.deepchatAgents.saveFeedback.saved')
  if (saveStatus.value === 'error') return saveError.value ?? ''
  return ''
})
watch(saveStatus, async (status) => {
  if (status !== 'success' && status !== 'error') return
  await nextTick()
  if (document.activeElement === document.body)
    agentNameField.value?.querySelector('input')?.focus()
})
const deleting = ref(false)
const selectedAgentId = ref<string | null>(null)
const chatOpen = ref(false)
const assistantOpen = ref(false)
const judgmentOpen = ref(false)
const visionOpen = ref(false)
const imageGenerationOpen = ref(false)
type ModelSelectHandle = { focusSearchInput?: () => boolean }
const modelSelectRefs = new Map<ModelKey, ModelSelectHandle>()
const setModelSelectRef = (key: ModelKey, el: unknown) => {
  if (el && typeof el === 'object') {
    modelSelectRefs.set(key, el as ModelSelectHandle)
    return
  }
  modelSelectRefs.delete(key)
}
const handleModelPopoverOpenAutoFocus = (key: ModelKey, event: Event) => {
  if (modelSelectRefs.get(key)?.focusSearchInput?.()) {
    event.preventDefault()
  }
}
const outputLimitsOpen = ref(false)
const systemPromptDialogOpen = ref(false)
const loadingSystemPrompts = ref(false)
const systemPromptTemplates = ref<SystemPrompt[]>([])
const transferDialogOpen = ref(false)
const transferDialogLoading = ref(false)
const transferDialogBusy = ref(false)
const transferDialogError = ref<string | null>(null)
const transferImpact = ref<AgentTransferImpact | null>(null)
const pendingDeleteAgent = ref<{ id: string; name: string } | null>(null)
const originalForm = ref<FormState | null>(null)
const originalFormSignature = ref<string | null>(null)

const form = reactive<FormState>({
  id: null,
  protected: false,
  name: '',
  enabled: true,
  description: '',
  avatarKind: 'default',
  lucideIcon: 'bot',
  lightColor: '#111827',
  darkColor: '#f8fafc',
  monogramText: '',
  monogramBackgroundColor: '#dbeafe',
  chatModel: null,
  assistantModel: null,
  judgmentModel: null,
  visionModel: null,
  imageGenerationModel: null,
  defaultProjectPath: '',
  systemPrompt: '',
  permissionMode: 'full_access',
  defaultToolMode: null,
  subagentEnabled: true,
  defaultOrchestrationPolicy: 'explicit',
  subagents: normalizeDeepChatSubagentSlots(createDefaultDeepChatSubagentSlots()),
  disabledAgentTools: dimDisabledTools([...DEFAULT_DISABLED_AGENT_TOOLS]),
  autoCompactionEnabled: uiSettingsStore.autoCompactionEnabled,
  autoCompactionTriggerThreshold: String(
    resolveAutoCompactionTriggerPercent(uiSettingsStore.autoCompactionTriggerThreshold)
  ),
  autoCompactionRetainRecentPairs: String(uiSettingsStore.autoCompactionRetainRecentPairs),
  readFileAutoTruncateChars: String(DEFAULT_AGENT_OUTPUT_LIMITS.readFileAutoTruncateChars),
  toolOutputInlineChars: String(DEFAULT_AGENT_OUTPUT_LIMITS.toolOutputInlineChars),
  commandOutputInlineChars: String(DEFAULT_AGENT_OUTPUT_LIMITS.commandOutputInlineChars),
  memoryEnabled: false
})

const avatarKindOptions = computed(() => [
  {
    value: 'default' as const,
    label: t('settings.deepchatAgents.avatarDefault'),
    description: t('settings.deepchatAgents.avatarDefaultDesc')
  },
  {
    value: 'lucide' as const,
    label: t('settings.deepchatAgents.avatarLucide'),
    description: t('settings.deepchatAgents.avatarLucideDesc')
  },
  {
    value: 'monogram' as const,
    label: t('settings.deepchatAgents.avatarMonogram'),
    description: t('settings.deepchatAgents.avatarMonogramDesc')
  }
])
const lucideIcons = computed(() => LUCIDE_ICONS)
const modelFields = computed(() => [
  { key: 'chatModel' as const, label: t('settings.deepchatAgents.chatModel'), open: chatOpen },
  {
    key: 'assistantModel' as const,
    label: t('settings.deepchatAgents.assistantModel'),
    open: assistantOpen
  },
  {
    key: 'judgmentModel' as const,
    label: t('settings.deepchatAgents.judgmentModel'),
    open: judgmentOpen
  },
  {
    key: 'visionModel' as const,
    label: t('settings.deepchatAgents.visionModel'),
    open: visionOpen
  },
  {
    key: 'imageGenerationModel' as const,
    label: t('settings.deepchatAgents.imageGenerationModel'),
    open: imageGenerationOpen
  }
])
const permissionOptions = computed(() => [
  {
    value: 'default' as const,
    label: t('settings.deepchatAgents.permissionDefault'),
    icon: 'lucide:shield',
    iconClass: 'text-muted-foreground'
  },
  {
    value: 'full_access' as const,
    label: t('settings.deepchatAgents.permissionFullAccess'),
    icon: 'lucide:shield-alert',
    iconClass: 'text-orange-500'
  }
])
const permissionModeLabel = computed(
  () => permissionOptions.value.find((option) => option.value === form.permissionMode)?.label ?? ''
)
const permissionIcon = computed(
  () =>
    permissionOptions.value.find((option) => option.value === form.permissionMode)?.icon ??
    'lucide:shield'
)
const TOOL_MODE_ICONS: Record<ToolMode, string> = {
  agent: 'lucide:bot',
  code: 'lucide:code',
  minimal: 'lucide:feather'
}
const toolModeOptions = computed<
  Array<{ value: ToolModeOverride; label: string; description: string; icon: string }>
>(() => [
  {
    value: null,
    label: t('chat.input.toolMode.modelDefault'),
    description: t('settings.deepchatAgents.defaultToolModeModelDefaultDesc'),
    icon: 'lucide:sparkles'
  },
  ...AVAILABLE_TOOL_MODES.map((mode) => ({
    value: mode,
    label: t(`chat.input.toolMode.options.${mode}`),
    description: t(`chat.input.toolMode.descriptions.${mode}`),
    icon: TOOL_MODE_ICONS[mode]
  }))
])
const selectedToolModeOption = computed(
  () =>
    toolModeOptions.value.find((option) => option.value === form.defaultToolMode) ??
    toolModeOptions.value[0]
)
const pathLabel = (value: string) => value.split(/[/\\]/).pop() ?? value
const directoryOptions = computed(() => {
  const normalizedCurrentPath = normalizePath(form.defaultProjectPath)
  const options = new Map<string, { path: string; name: string }>()

  if (normalizedCurrentPath) {
    options.set(normalizedCurrentPath, {
      path: normalizedCurrentPath,
      name: pathLabel(normalizedCurrentPath)
    })
  }

  for (const project of recentProjects.value) {
    const normalizedPath = normalizePath(project.path)
    if (!normalizedPath || options.has(normalizedPath)) {
      continue
    }

    options.set(normalizedPath, {
      path: normalizedPath,
      name: project.name || pathLabel(normalizedPath)
    })
  }

  return Array.from(options.values())
})
const defaultProjectPathLabel = computed(() => {
  const normalized = normalizePath(form.defaultProjectPath)
  return normalized
    ? pathLabel(normalized)
    : t('settings.deepchatAgents.defaultProjectPathPlaceholder')
})
const defaultProjectPathTitle = computed(
  () =>
    normalizePath(form.defaultProjectPath) ??
    t('settings.deepchatAgents.defaultProjectPathPlaceholder')
)
const getGroupLabel = (serverName: string) => {
  switch (serverName) {
    case 'agent-filesystem':
      return t('chat.input.tools.groups.agentFilesystem')
    case 'agent-core':
      return t('chat.input.tools.groups.agentCore')
    case 'agent-image-generation':
      return t('chat.input.tools.groups.agentImageGeneration')
    case 'agent-skills':
      return t('chat.input.tools.groups.agentSkills')
    case 'deepchat-settings':
      return t('chat.input.tools.groups.deepchatSettings')
    case 'yobrowser':
      return t('chat.input.tools.groups.yobrowser')
    default:
      return serverName
  }
}
const groupedTools = computed<ToolGroup[]>(() => {
  const groups = new Map<string, MCPToolDefinition[]>()

  for (const tool of tools.value) {
    const existing = groups.get(tool.server.name) ?? []
    existing.push(tool)
    groups.set(tool.server.name, existing)
  }

  return Array.from(groups.entries())
    .map(([name, items]) => ({
      name,
      label: getGroupLabel(name),
      tools: [...items].sort((left, right) => left.function.name.localeCompare(right.function.name))
    }))
    .sort((left, right) => {
      const leftIndex = GROUP_ORDER.indexOf(left.name)
      const rightIndex = GROUP_ORDER.indexOf(right.name)

      if (leftIndex >= 0 && rightIndex >= 0) {
        return leftIndex - rightIndex
      }
      if (leftIndex >= 0) {
        return -1
      }
      if (rightIndex >= 0) {
        return 1
      }
      return left.name.localeCompare(right.name)
    })
})
const deepchatAgents = computed(() =>
  allAgents.value
    .filter((agent) => agent.type === 'deepchat')
    .sort((a, b) =>
      a.id === 'deepchat' ? -1 : b.id === 'deepchat' ? 1 : a.name.localeCompare(b.name)
    )
)
const isAvailableSubagentTargetAgent = (agent: Agent) => {
  if (agent.type === 'deepchat') {
    return true
  }

  if (agent.type !== 'acp') {
    return false
  }

  return agent.source !== 'registry' || agent.installState?.status === 'installed'
}
const availableSubagentTargetAgents = computed(() =>
  allAgents.value.filter(isAvailableSubagentTargetAgent).sort((left, right) => {
    if (left.type !== right.type) {
      return left.type === 'deepchat' ? -1 : 1
    }
    return left.name.localeCompare(right.name)
  })
)
const transferAgents = computed(() =>
  allAgents.value
    .filter((agent) => agent.type === 'deepchat')
    .map((agent) => ({
      id: agent.id,
      name: agent.name,
      type: agent.type,
      enabled: agent.enabled
    }))
)
const subagentTargetOptions = computed<SelectOption[]>(() => [
  {
    value: CURRENT_SUBAGENT_TARGET,
    label: t('settings.deepchatAgents.subagentTargetSelf')
  },
  ...availableSubagentTargetAgents.value.map((agent) => ({
    value: agent.id,
    label: agent.name
  }))
])
const draftSidebarAgent = computed<SidebarAgentItem>(() => ({
  id: DRAFT_AGENT_ID,
  name: form.name.trim() || t('settings.deepchatAgents.unnamed'),
  enabled: form.enabled,
  protected: false,
  avatar: buildAvatar()
}))
const sidebarAgents = computed<SidebarAgentItem[]>(() => {
  const savedAgents = deepchatAgents.value.map((agent) => ({
    id: agent.id,
    name: agent.name,
    enabled: agent.enabled,
    protected: Boolean(agent.protected),
    avatar: agent.avatar ?? null,
    icon: agent.icon
  }))

  if (selectedAgentId.value !== DRAFT_AGENT_ID) {
    return savedAgents
  }

  if (savedAgents[0]?.id === 'deepchat') {
    return [savedAgents[0], draftSidebarAgent.value, ...savedAgents.slice(1)]
  }

  return [draftSidebarAgent.value, ...savedAgents]
})
const previewAgent = computed(() => ({
  id: form.id ?? 'preview',
  name: form.name || t('settings.deepchatAgents.unnamed'),
  type: 'deepchat' as const,
  icon: undefined,
  avatar: buildAvatar()
}))

const emptyForm = (): FormState => ({
  id: null,
  protected: false,
  name: '',
  enabled: true,
  description: '',
  avatarKind: 'default',
  lucideIcon: 'bot',
  lightColor: '#111827',
  darkColor: '#f8fafc',
  monogramText: '',
  monogramBackgroundColor: '#dbeafe',
  chatModel: null,
  assistantModel: null,
  judgmentModel: null,
  visionModel: null,
  imageGenerationModel: null,
  defaultProjectPath: '',
  systemPrompt: '',
  permissionMode: 'full_access',
  defaultToolMode: null,
  subagentEnabled: true,
  defaultOrchestrationPolicy: 'explicit',
  subagents: normalizeDeepChatSubagentSlots(createDefaultDeepChatSubagentSlots()),
  disabledAgentTools: dimDisabledTools([...DEFAULT_DISABLED_AGENT_TOOLS]),
  autoCompactionEnabled: uiSettingsStore.autoCompactionEnabled,
  autoCompactionTriggerThreshold: String(
    resolveAutoCompactionTriggerPercent(uiSettingsStore.autoCompactionTriggerThreshold)
  ),
  autoCompactionRetainRecentPairs: String(uiSettingsStore.autoCompactionRetainRecentPairs),
  readFileAutoTruncateChars: String(DEFAULT_AGENT_OUTPUT_LIMITS.readFileAutoTruncateChars),
  toolOutputInlineChars: String(DEFAULT_AGENT_OUTPUT_LIMITS.toolOutputInlineChars),
  commandOutputInlineChars: String(DEFAULT_AGENT_OUTPUT_LIMITS.commandOutputInlineChars),
  memoryEnabled: false
})

const cloneForm = (state: FormState): FormState => JSON.parse(JSON.stringify(state)) as FormState
const assignForm = (next: FormState) => {
  Object.assign(form, next)
  originalForm.value = cloneForm(next)
  originalFormSignature.value = serializeCanonicalForm(next)
}
const normalizePath = (value: string | null | undefined) => {
  const normalized = value?.trim()
  return normalized ? normalized : null
}
const buildModelSelection = (
  selection: EditableModel | null | undefined
): DeepChatAgentModelSelection | null =>
  selection
    ? {
        providerId: selection.providerId,
        modelId: selection.modelId
      }
    : null
const normalizeNumericInput = (
  value: EditableNumberValue | null | undefined,
  options: { fallback: number; min: number; max: number; integer?: boolean }
) => {
  if (value === '' || value === null || value === undefined) {
    return options.fallback
  }

  const parsed = typeof value === 'number' ? value : Number(value.trim())
  if (!Number.isFinite(parsed)) {
    return options.fallback
  }

  const normalized = options.integer ? Math.round(parsed) : parsed
  return Math.min(options.max, Math.max(options.min, normalized))
}
const invalidCompactionThreshold = computed(() => {
  const value = Number(form.autoCompactionTriggerThreshold)
  return !Number.isFinite(value) || value < thresholdMin || value > thresholdMax
})
const normalizeAutoCompactionRetainRecentPairs = (value: EditableNumberValue | null | undefined) =>
  normalizeNumericInput(value, {
    fallback: AUTO_COMPACTION_RETAIN_RECENT_PAIRS_DEFAULT,
    min: AUTO_COMPACTION_RETAIN_RECENT_PAIRS_MIN,
    max: AUTO_COMPACTION_RETAIN_RECENT_PAIRS_MAX,
    integer: true
  })
const normalizeOutputLimit = (value: EditableNumberValue | null | undefined, fallback: number) =>
  normalizeNumericInput(value, {
    fallback,
    min: AGENT_OUTPUT_LIMIT_MIN_CHARS,
    max: AGENT_OUTPUT_LIMIT_MAX_CHARS,
    integer: true
  })
const buildEditableConfig = (state: FormState): DeepChatAgentConfig => {
  const config: DeepChatAgentConfig = {
    defaultModelPreset: buildModelSelection(state.chatModel),
    assistantModel: buildModelSelection(state.assistantModel),
    judgmentModel: buildModelSelection(state.judgmentModel),
    visionModel: buildModelSelection(state.visionModel),
    imageGenerationModel: buildModelSelection(state.imageGenerationModel),
    defaultProjectPath: normalizePath(state.defaultProjectPath),
    systemPrompt: state.systemPrompt,
    permissionMode: state.permissionMode,
    defaultToolMode: state.defaultToolMode,
    subagentEnabled: state.subagentEnabled,
    defaultOrchestrationPolicy: state.defaultOrchestrationPolicy,
    subagents: normalizeDeepChatSubagentSlots(state.subagents),
    disabledAgentTools: [...state.disabledAgentTools].sort(),
    autoCompactionEnabled: state.autoCompactionEnabled,
    autoCompactionTriggerThreshold: Number(state.autoCompactionTriggerThreshold),
    autoCompactionRetainRecentPairs: normalizeAutoCompactionRetainRecentPairs(
      state.autoCompactionRetainRecentPairs
    ),
    readFileAutoTruncateChars: normalizeOutputLimit(
      state.readFileAutoTruncateChars,
      DEFAULT_AGENT_OUTPUT_LIMITS.readFileAutoTruncateChars
    ),
    toolOutputInlineChars: normalizeOutputLimit(
      state.toolOutputInlineChars,
      DEFAULT_AGENT_OUTPUT_LIMITS.toolOutputInlineChars
    ),
    commandOutputInlineChars: normalizeOutputLimit(
      state.commandOutputInlineChars,
      DEFAULT_AGENT_OUTPUT_LIMITS.commandOutputInlineChars
    ),
    memoryEnabled: state.memoryEnabled
  }
  return config
}
const hasOwn = (value: object, key: PropertyKey): boolean =>
  Object.prototype.hasOwnProperty.call(value, key)
const isSameConfigValue = (left: unknown, right: unknown): boolean =>
  JSON.stringify(left) === JSON.stringify(right)
const setConfigValue = <K extends keyof DeepChatAgentConfig>(
  patch: DeepChatAgentConfig,
  key: K,
  value: DeepChatAgentConfig[K]
) => {
  patch[key] = value
}
const buildUpdateConfigPatch = (state: FormState = form): DeepChatAgentConfig | undefined => {
  const baselineForm = originalForm.value
  if (!baselineForm) {
    return buildEditableConfig(state)
  }

  const current = buildEditableConfig(state)
  const baseline = buildEditableConfig(baselineForm)
  const patch: DeepChatAgentConfig = {}

  for (const key of CONFIG_DIFF_KEYS) {
    if (!hasOwn(current, key)) continue
    if (!isSameConfigValue(current[key], baseline[key])) {
      setConfigValue(patch, key, current[key])
    }
  }

  return Object.keys(patch).length > 0 ? patch : undefined
}
const createAgentSlotId = () =>
  `slot-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
const numText = (value: unknown) =>
  typeof value === 'number' && Number.isFinite(value) ? String(value) : ''
const buildAvatar = (state: FormState = form): AgentAvatarValue | null => {
  if (state.avatarKind === 'lucide' && state.lucideIcon.trim()) {
    return {
      kind: 'lucide',
      icon: state.lucideIcon.trim(),
      lightColor: state.lightColor || null,
      darkColor: state.darkColor || null
    }
  }
  if (state.avatarKind === 'monogram' && state.monogramText.trim()) {
    return {
      kind: 'monogram',
      text: state.monogramText.trim(),
      backgroundColor: state.monogramBackgroundColor || null
    }
  }
  return null
}
const buildCanonicalAgentInput = (state: FormState) => ({
  name: state.name.trim(),
  enabled: state.enabled,
  description: state.description.trim(),
  avatar: buildAvatar(state),
  config: buildEditableConfig(state)
})
const serializeCanonicalForm = (state: FormState): string =>
  JSON.stringify(buildCanonicalAgentInput(state))
const currentFormSignature = computed(() => serializeCanonicalForm(form))
const isDirty = computed(
  () =>
    originalFormSignature.value !== null &&
    currentFormSignature.value !== originalFormSignature.value
)
const fromAgent = (agent?: Agent | null): FormState => {
  if (!agent) return emptyForm()
  const config = agent.config ?? {}
  return {
    id: agent.id,
    protected: Boolean(agent.protected),
    name: agent.name,
    enabled: agent.enabled,
    description: agent.description ?? '',
    avatarKind: agent.avatar?.kind ?? 'default',
    lucideIcon: agent.avatar?.kind === 'lucide' ? agent.avatar.icon : 'bot',
    lightColor:
      agent.avatar?.kind === 'lucide' ? (agent.avatar.lightColor ?? '#111827') : '#111827',
    darkColor: agent.avatar?.kind === 'lucide' ? (agent.avatar.darkColor ?? '#f8fafc') : '#f8fafc',
    monogramText: agent.avatar?.kind === 'monogram' ? agent.avatar.text : '',
    monogramBackgroundColor:
      agent.avatar?.kind === 'monogram' ? (agent.avatar.backgroundColor ?? '#dbeafe') : '#dbeafe',
    chatModel: config.defaultModelPreset
      ? {
          providerId: config.defaultModelPreset.providerId,
          modelId: config.defaultModelPreset.modelId
        }
      : null,
    assistantModel: config.assistantModel
      ? { providerId: config.assistantModel.providerId, modelId: config.assistantModel.modelId }
      : null,
    judgmentModel: config.judgmentModel
      ? { providerId: config.judgmentModel.providerId, modelId: config.judgmentModel.modelId }
      : null,
    visionModel: config.visionModel
      ? { providerId: config.visionModel.providerId, modelId: config.visionModel.modelId }
      : null,
    imageGenerationModel: config.imageGenerationModel
      ? {
          providerId: config.imageGenerationModel.providerId,
          modelId: config.imageGenerationModel.modelId
        }
      : null,
    defaultProjectPath: normalizePath(config.defaultProjectPath) ?? '',
    systemPrompt: config.systemPrompt ?? '',
    permissionMode: config.permissionMode === 'default' ? 'default' : 'full_access',
    defaultToolMode: normalizeToolModeOverride(config.defaultToolMode),
    subagentEnabled: config.subagentEnabled ?? true,
    defaultOrchestrationPolicy: normalizeOrchestrationPolicy(config.defaultOrchestrationPolicy),
    subagents: normalizeDeepChatSubagentSlots(
      config.subagents ?? createDefaultDeepChatSubagentSlots()
    ),
    disabledAgentTools: dimDisabledTools([
      ...(config.disabledAgentTools ?? DEFAULT_DISABLED_AGENT_TOOLS)
    ]),
    autoCompactionEnabled: config.autoCompactionEnabled ?? true,
    autoCompactionTriggerThreshold: numText(
      resolveAutoCompactionTriggerPercent(config.autoCompactionTriggerThreshold)
    ),
    autoCompactionRetainRecentPairs: numText(
      config.autoCompactionRetainRecentPairs ?? AUTO_COMPACTION_RETAIN_RECENT_PAIRS_DEFAULT
    ),
    readFileAutoTruncateChars: numText(
      config.readFileAutoTruncateChars ?? DEFAULT_AGENT_OUTPUT_LIMITS.readFileAutoTruncateChars
    ),
    toolOutputInlineChars: numText(
      config.toolOutputInlineChars ?? DEFAULT_AGENT_OUTPUT_LIMITS.toolOutputInlineChars
    ),
    commandOutputInlineChars: numText(
      config.commandOutputInlineChars ?? DEFAULT_AGENT_OUTPUT_LIMITS.commandOutputInlineChars
    ),
    memoryEnabled: config.memoryEnabled ?? false
  }
}
const modelText = (selection: EditableModel | undefined) => {
  if (!selection?.providerId || !selection?.modelId) {
    return t('common.selectModel')
  }

  const providerModels = modelStore.allProviderModels.find(
    (entry) => entry.providerId === selection.providerId
  )
  const matchedModel = providerModels?.models.find((model) => model.id === selection.modelId)
  if (matchedModel) {
    return matchedModel.name || matchedModel.id
  }

  const fallbackMatch = modelStore.findModelByIdOrName(selection.modelId)
  return fallbackMatch?.model.name || selection.modelId
}
const getModelLabel = (key: ModelKey) => modelText(form[key])
const getModelIconId = (key: ModelKey) => form[key]?.modelId ?? ''
const getModelSelectTypes = (key: ModelKey) => {
  if (key === 'imageGenerationModel') return [ModelType.ImageGeneration]
  if (key === 'judgmentModel') return [ModelType.Judgment]
  return undefined
}
const getSubagentTargetValue = (slot: EditableSubagentSlot) =>
  slot.targetType === 'self'
    ? CURRENT_SUBAGENT_TARGET
    : (slot.targetAgentId ?? CURRENT_SUBAGENT_TARGET)

const setSubagentTarget = (slot: EditableSubagentSlot, targetValue: string) => {
  if (targetValue === CURRENT_SUBAGENT_TARGET) {
    slot.targetType = 'self'
    delete slot.targetAgentId
    return
  }

  slot.targetType = 'agent'
  slot.targetAgentId = targetValue
}

const handleSubagentTargetChange = (slot: EditableSubagentSlot, event: Event) => {
  const target = event.target
  if (!(target instanceof HTMLSelectElement)) {
    return
  }

  setSubagentTarget(slot, target.value)
}

const addSubagentSlot = () => {
  if (form.subagents.length >= subagentSlotLimit) {
    return
  }

  form.subagents.push({
    id: createAgentSlotId(),
    targetType: 'self',
    displayName: '',
    description: ''
  })
}
const setSubagentEnabled = (enabled: boolean) => {
  if (enabled && normalizeDeepChatSubagentSlots(form.subagents).length === 0) {
    form.subagents = normalizeDeepChatSubagentSlots(createDefaultDeepChatSubagentSlots())
  }
  form.subagentEnabled = enabled
}
const removeSubagentSlot = (index: number) => {
  if (!form.subagents[index] || (form.subagentEnabled && form.subagents.length <= 1)) {
    return
  }

  form.subagents.splice(index, 1)
}
const clearModel = (key: ModelKey) => {
  form[key] = null
}
const setMemoryEnabled = (value: boolean) => {
  form.memoryEnabled = value
}
const resetOutputLimits = () => {
  form.readFileAutoTruncateChars = String(DEFAULT_AGENT_OUTPUT_LIMITS.readFileAutoTruncateChars)
  form.toolOutputInlineChars = String(DEFAULT_AGENT_OUTPUT_LIMITS.toolOutputInlineChars)
  form.commandOutputInlineChars = String(DEFAULT_AGENT_OUTPUT_LIMITS.commandOutputInlineChars)
}
const openMemorySettings = () => {
  if (!form.id || form.id === DRAFT_AGENT_ID) return
  void router.push({ name: 'settings-memory', query: { agentId: form.id } })
}
const selectModel = (key: ModelKey, model: RENDERER_MODEL_META, providerId: string) => {
  form[key] = { providerId, modelId: model.id }
  if (key === 'chatModel') chatOpen.value = false
  if (key === 'assistantModel') assistantOpen.value = false
  if (key === 'judgmentModel') judgmentOpen.value = false
  if (key === 'visionModel') visionOpen.value = false
  if (key === 'imageGenerationModel') imageGenerationOpen.value = false
}
const loadSystemPromptTemplates = async () => {
  loadingSystemPrompts.value = true
  try {
    const prompts = await configClient.getSystemPrompts()
    systemPromptTemplates.value = Array.isArray(prompts)
      ? [...prompts].sort(
          (a, b) =>
            Number(Boolean(b.isDefault)) - Number(Boolean(a.isDefault)) ||
            a.name.localeCompare(b.name)
        )
      : []
  } catch {
    systemPromptTemplates.value = []
  } finally {
    loadingSystemPrompts.value = false
  }
}
const openSystemPromptPicker = () => {
  systemPromptDialogOpen.value = true
  void loadSystemPromptTemplates()
}
const applySystemPromptTemplate = (prompt: SystemPrompt) => {
  form.systemPrompt = prompt.content ?? ''
  systemPromptDialogOpen.value = false
}
const pickDefaultProjectPath = async () => {
  try {
    const selectedPath = await projectClient.selectDirectory()
    if (selectedPath) {
      form.defaultProjectPath = selectedPath
    }
  } catch (error) {
    console.warn('[DeepChatAgentsSettings] Failed to select default project path:', error)
  }
}
const clearDefaultProjectPath = () => {
  form.defaultProjectPath = ''
}
const selectDefaultProjectPath = (projectPath: string) => {
  form.defaultProjectPath = projectPath
}
const isToolEnabled = (toolName: string) => !form.disabledAgentTools.includes(toolName)
const toggleTool = (toolName: string) => {
  setToolEnabled(toolName, !isToolEnabled(toolName))
}
const setToolEnabled = (toolName: string, enabled: boolean) => {
  const next = new Set(form.disabledAgentTools)
  if (enabled) next.delete(toolName)
  else next.add(toolName)
  form.disabledAgentTools = Array.from(next).sort((a, b) => a.localeCompare(b))
}
const getGroupToolNames = (group: ToolGroup) => group.tools.map((tool) => tool.function.name)
const isGroupEnabled = (group: ToolGroup) =>
  getGroupToolNames(group).some((toolName) => isToolEnabled(toolName))
const setGroupEnabled = (group: ToolGroup, enabled: boolean) => {
  const next = new Set(form.disabledAgentTools)

  for (const toolName of getGroupToolNames(group)) {
    if (enabled) next.delete(toolName)
    else next.add(toolName)
  }

  form.disabledAgentTools = Array.from(next).sort((a, b) => a.localeCompare(b))
}
const loadRecentProjects = async () => {
  try {
    const result = await projectClient.listRecent(8)
    recentProjects.value = Array.isArray(result) ? result : []
  } catch {
    recentProjects.value = []
  }
}
const loadTools = async () => {
  try {
    const definitions = await toolClient.getConfigurableAgentToolDefinitions({ chatMode: 'agent' })
    tools.value = Array.isArray(definitions)
      ? definitions
          .filter((tool) => tool.source === 'agent')
          .sort((a, b) => a.function.name.localeCompare(b.function.name))
      : []
  } catch {
    tools.value = []
  }
}
const loadAgents = async (preferredId?: string | null) => {
  const list = await configClient.listAgents()
  allAgents.value = list
  const nextId =
    preferredId && deepchatAgents.value.some((agent) => agent.id === preferredId)
      ? preferredId
      : (deepchatAgents.value[0]?.id ?? null)
  selectedAgentId.value = nextId
  assignForm(fromAgent(deepchatAgents.value.find((agent) => agent.id === nextId) ?? null))
}
const upsertSavedAgent = (savedAgent: Agent) => {
  const existingIndex = allAgents.value.findIndex((agent) => agent.id === savedAgent.id)
  allAgents.value =
    existingIndex === -1
      ? [...allAgents.value, savedAgent]
      : allAgents.value.map((agent, index) => (index === existingIndex ? savedAgent : agent))
}
const applySavedAgent = (savedAgent: Agent) => {
  const savedForm = fromAgent(savedAgent)
  upsertSavedAgent(savedAgent)
  selectedAgentId.value = savedAgent.id
  assignForm(savedForm)
}
const applyPersistedFormFallback = (savedAgent: Agent, submittedForm: FormState) => {
  const persistedForm = cloneForm(submittedForm)
  persistedForm.id = savedAgent.id
  persistedForm.protected = Boolean(savedAgent.protected)
  const persistedInput = buildCanonicalAgentInput(submittedForm)
  const fallbackAgent: Agent = {
    ...savedAgent,
    ...persistedInput,
    id: savedAgent.id,
    type: 'deepchat',
    config: {
      ...savedAgent.config,
      ...persistedInput.config
    }
  }
  upsertSavedAgent(fallbackAgent)
  selectedAgentId.value = savedAgent.id
  assignForm(persistedForm)
}
const activateDraft = () => {
  selectedAgentId.value = DRAFT_AGENT_ID
  assignForm(emptyForm())
}
const activateAgent = (agentId: string) => {
  if (agentId === DRAFT_AGENT_ID) {
    activateDraft()
    return
  }

  selectedAgentId.value = agentId
  assignForm(fromAgent(deepchatAgents.value.find((agent) => agent.id === agentId) ?? null))
}
const selectAgent = async (agentId: string) => {
  if (saving.value || selectedAgentId.value === agentId) return
  if (await settingsLeaveGuard.requestLeave()) {
    activateAgent(agentId)
  }
}
const startCreate = async () => {
  if (saving.value || selectedAgentId.value === DRAFT_AGENT_ID) return
  if (await settingsLeaveGuard.requestLeave()) {
    activateDraft()
  }
}
const resetEditor = () => {
  if (saving.value) return
  const agentId = selectedAgentId.value
  if (!agentId || agentId === DRAFT_AGENT_ID) {
    activateDraft()
    return
  }

  activateAgent(agentId)
}
const saveAgent = () => {
  if (saving.value || !isDirty.value || !form.name.trim() || invalidCompactionThreshold.value)
    return

  saveError.value = null
  void runSave(async () => {
    const submittedForm = cloneForm(form)
    const canonicalInput = buildCanonicalAgentInput(submittedForm)
    const { config, ...basePayload } = canonicalInput
    let savedAgent: Agent
    if (submittedForm.id) {
      const configPatch = buildUpdateConfigPatch(submittedForm)
      const payload: UpdateDeepChatAgentInput = {
        ...basePayload,
        ...(configPatch ? { config: configPatch } : {})
      }
      const updated = await configClient.updateDeepChatAgent(submittedForm.id, payload)
      if (!updated) {
        throw new Error(`Agent "${submittedForm.id}" no longer exists`)
      }
      savedAgent = updated
    } else {
      const payload: CreateDeepChatAgentInput = {
        ...basePayload,
        config
      }
      savedAgent = await configClient.createDeepChatAgent(payload)
    }
    try {
      applySavedAgent(savedAgent)
    } catch (error) {
      console.error('[DeepChatAgents] Failed to project saved agent', error)
      try {
        applyPersistedFormFallback(savedAgent, submittedForm)
      } catch (fallbackError) {
        console.error('[DeepChatAgents] Failed to apply persisted form fallback', fallbackError)
      }
    }
  }).catch((error: unknown) => {
    console.error('[DeepChatAgents] Save failed', error)
    saveError.value = t('settings.deepchatAgents.saveFeedback.saveFailed')
  })
}
const removeAgent = async () => {
  if (!form.id || form.protected) return
  pendingDeleteAgent.value = { id: form.id, name: form.name }
  transferDialogOpen.value = true
  transferDialogLoading.value = true
  transferDialogError.value = null
  transferImpact.value = null
  try {
    const sessionClient = createSessionClient()
    const [impact, list] = await Promise.all([
      sessionClient.getAgentTransferImpact(form.id),
      configClient.listAgents()
    ])
    transferImpact.value = impact
    allAgents.value = list
  } catch (error) {
    console.error('[DeepChatAgents] Failed to load transfer impact', error)
    transferDialogError.value = t('common.error.operationFailed')
  } finally {
    transferDialogLoading.value = false
  }
}

const finishDeleteAgent = async (agentId: string) => {
  const result = await configClient.deleteDeepChatAgent(agentId)
  if (!result.removed) {
    transferDialogError.value = t('dialog.agentTransfer.agentDeleteBlocked')
    return
  }
  allAgents.value = allAgents.value.filter((agent) => agent.id !== agentId)
  const nextAgent =
    deepchatAgents.value.find((agent) => agent.id === 'deepchat') ?? deepchatAgents.value[0] ?? null
  selectedAgentId.value = nextAgent?.id ?? null
  assignForm(fromAgent(nextAgent))
  transferDialogOpen.value = false
  pendingDeleteAgent.value = null
  if (result.cleanupPendingRestart) {
    try {
      notifyRenderer({
        kind: 'info',
        code: 'settings.deepchatAgent.cleanupPendingRestart',
        title: t('settings.deepchatAgents.memoryManager.cleanupPendingRestart')
      })
    } catch (error) {
      console.error('[DeepChatAgents] Failed to present cleanup notice', error)
    }
  }
}

const handleDeleteAgentWithMove = async (payload: { targetAgentId: string }) => {
  const agent = pendingDeleteAgent.value
  if (!agent) return
  deleting.value = true
  transferDialogBusy.value = true
  transferDialogError.value = null
  try {
    const sessionClient = createSessionClient()
    await sessionClient.moveAgentSessions(agent.id, payload.targetAgentId)
    await finishDeleteAgent(agent.id)
  } catch (error) {
    console.error('[DeepChatAgents] Failed to move sessions before deletion', error)
    transferDialogError.value = t('common.error.operationFailed')
  } finally {
    deleting.value = false
    transferDialogBusy.value = false
  }
}

const handleDeleteAgentWithSessions = async () => {
  const agent = pendingDeleteAgent.value
  if (!agent) return
  deleting.value = true
  transferDialogBusy.value = true
  transferDialogError.value = null
  try {
    const sessionClient = createSessionClient()
    await sessionClient.deleteAgentSessions(agent.id)
    await finishDeleteAgent(agent.id)
  } catch (error) {
    console.error('[DeepChatAgents] Failed to delete agent sessions', error)
    transferDialogError.value = t('common.error.operationFailed')
  } finally {
    deleting.value = false
    transferDialogBusy.value = false
  }
}

const leaveGuardLease = settingsLeaveGuard.register({
  id: 'deepchat-agent-editor',
  onDiscard: resetEditor
})
const stopLeaveRiskSync = watch(
  [isDirty, saving],
  ([dirty, busy]) => {
    leaveGuardLease.setRisk(busy ? 'busy' : dirty ? 'dirty' : 'clean')
  },
  { immediate: true, flush: 'sync' }
)

const stopSaveErrorSync = watch(currentFormSignature, () => {
  saveError.value = null
})

onBeforeUnmount(() => {
  stopLeaveRiskSync()
  stopSaveErrorSync()
  leaveGuardLease.release()
})

onMounted(async () => {
  await Promise.all([loadTools(), loadRecentProjects(), loadAgents('deepchat')])
})
</script>

<style scoped>
.agent-editor-main {
  container-type: inline-size;
}

@container (min-width: 720px) {
  .agent-header-layout {
    flex-direction: row;
    align-items: flex-start;
    gap: 1rem;
  }

  .agent-header-actions {
    width: auto;
  }
}
</style>
