<template>
  <div :class="['w-full', props.maxWidthClass]">
    <div class="flex w-full items-center justify-between gap-2 py-1">
      <div class="flex min-w-max flex-1 items-center gap-1">
        <template v-if="isAcpAgent">
          <div
            v-if="props.showAgentBadge"
            :title="acpAgentLabel"
            class="acp-agent-badge flex h-6 min-w-14 shrink items-center gap-1 rounded-full px-2 text-xs text-muted-foreground"
          >
            <ModelIcon
              :model-id="acpAgentIconId"
              custom-class="w-3.5 h-3.5 shrink-0"
              :is-dark="themeStore.isDark"
            />
            <span class="max-w-[min(12rem,30vw)] truncate">{{ acpAgentLabel }}</span>
            <Spinner
              v-if="isAcpConfigLoading"
              class="acp-agent-loading-indicator size-3 shrink-0"
            />
          </div>

          <Popover
            v-for="option in acpInlineOptions"
            :key="option.id"
            :open="acpInlineOpenOptionId === option.id"
            @update:open="onAcpInlineOptionOpenChange(option.id, $event)"
          >
            <PopoverTrigger as-child>
              <DcButton
                variant="ghost"
                size="sm"
                :title="getAcpOptionDisplayValue(option)"
                :aria-label="`${option.label}: ${getAcpOptionDisplayValue(option)}`"
                :data-option-id="option.id"
                class="acp-inline-option h-6 min-w-8 shrink gap-1 px-2 text-xs text-muted-foreground hover:text-foreground"
                :class="
                  isAcpModelOption(option) ? 'min-w-14 max-w-[min(18rem,40vw)]' : 'composer-control'
                "
                :disabled="acpConfigReadOnly || isAcpOptionSaving(option.id)"
              >
                <ModelIcon
                  v-if="
                    isAcpModelOption(option) &&
                    resolveModelIconKey(String(option.currentValue).split('/').at(-1))
                  "
                  :model-id="resolveModelIconId(null, String(option.currentValue))"
                  custom-class="size-3.5 shrink-0"
                  :is-dark="themeStore.isDark"
                />
                <Icon v-else :icon="getAcpOptionIcon(option)" class="size-3.5 shrink-0" />
                <span :class="isAcpModelOption(option) ? 'min-w-0' : 'composer-control-details'">
                  <span class="flex min-w-0 items-center gap-1 overflow-hidden">
                    <span class="truncate">{{ getAcpOptionDisplayValue(option) }}</span>
                    <Icon icon="lucide:chevron-down" class="size-3 shrink-0" />
                  </span>
                </span>
              </DcButton>
            </PopoverTrigger>

            <PopoverContent
              align="start"
              :collision-padding="8"
              class="w-80 max-w-[calc(100vw-1rem)] overflow-hidden p-0"
            >
              <div class="border-b px-3 py-2">
                <div
                  :data-option-id="option.id"
                  class="acp-inline-option-title truncate text-sm font-medium"
                  :title="option.label"
                >
                  {{ option.label }}
                </div>
              </div>

              <div
                v-if="(option.options?.length ?? 0) > 0"
                class="dc-overscroll-contain max-h-60 overflow-x-hidden overflow-y-auto px-2 py-2"
              >
                <TooltipProvider :delay-duration="200">
                  <Tooltip
                    v-for="entry in option.options ?? []"
                    :key="`${option.id}-${entry.value}`"
                  >
                    <TooltipTrigger as-child>
                      <span
                        :role="isAcpOptionDisabled(option, entry.value) ? 'button' : undefined"
                        :aria-disabled="isAcpOptionDisabled(option, entry.value) || undefined"
                        :aria-label="
                          isAcpOptionDisabled(option, entry.value) ? entry.value : undefined
                        "
                        class="block rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                        :tabindex="isAcpOptionDisabled(option, entry.value) ? 0 : undefined"
                      >
                        <button
                          type="button"
                          :data-option-id="option.id"
                          :data-value="entry.value"
                          :disabled="isAcpOptionDisabled(option, entry.value)"
                          :aria-hidden="isAcpOptionDisabled(option, entry.value) || undefined"
                          :class="[
                            'acp-inline-option-item block w-full truncate rounded-md px-2 py-1.5 text-left text-xs transition-colors disabled:pointer-events-none disabled:opacity-60',
                            String(option.currentValue) === entry.value
                              ? 'bg-muted/60 text-foreground'
                              : 'text-muted-foreground enabled:hover:bg-muted/60 enabled:hover:text-foreground'
                          ]"
                          @click="onAcpSelectOption(option.id, entry.value)"
                        >
                          {{ entry.value }}
                        </button>
                      </span>
                    </TooltipTrigger>
                    <TooltipContent
                      :collision-padding="8"
                      class="max-w-[min(32rem,calc(100vw-1rem))] [overflow-wrap:anywhere]"
                    >
                      {{ entry.value }}
                    </TooltipContent>
                  </Tooltip>
                </TooltipProvider>
              </div>

              <div v-else class="px-3 py-4 text-xs text-muted-foreground">
                {{ t('chat.modelPicker.empty') }}
              </div>
            </PopoverContent>
          </Popover>
        </template>

        <Popover v-else-if="showModelPopover" v-model:open="isModelPanelOpen">
          <PopoverTrigger as-child>
            <DcButton
              data-testid="app-model-switcher"
              :data-selected-provider-id="effectiveModelSelection?.providerId ?? ''"
              :data-selected-model-id="effectiveModelSelection?.modelId ?? ''"
              variant="ghost"
              size="sm"
              :class="[
                'h-6 min-w-14 shrink gap-1 px-2 text-xs text-muted-foreground hover:text-foreground',
                !isModelOptionsReady ? 'opacity-70' : ''
              ]"
              :aria-busy="!isModelOptionsReady"
              :aria-label="`${t('settings.model.title')}: ${displayModelText}`"
              :title="displayModelText"
            >
              <ModelIcon
                :model-id="displayIconId"
                custom-class="w-3.5 h-3.5 shrink-0"
                :is-dark="themeStore.isDark"
              />
              <span class="max-w-[min(15rem,40vw)] truncate">{{ displayModelText }}</span>
              <Spinner v-if="showModelOptionsLoading" class="size-3 shrink-0" />
              <Icon v-else icon="lucide:chevron-down" class="size-3 shrink-0" />
            </DcButton>
          </PopoverTrigger>

          <PopoverContent
            align="start"
            class="z-72 w-[20rem] max-w-[calc(100vw-1rem)] overflow-hidden p-0"
          >
            <div class="flex max-h-[min(28rem,var(--reka-popover-content-available-height))]">
              <div class="flex w-full min-w-0 flex-col">
                <div v-if="isModelOptionsReady" class="border-b px-2.5 py-2">
                  <Input
                    data-model-search-input="true"
                    v-model="modelSearchKeyword"
                    class="h-8 px-2 text-xs"
                    :aria-label="t('model.search.placeholder')"
                    :placeholder="t('model.search.placeholder')"
                  />
                </div>

                <div class="dc-overscroll-contain min-h-0 max-h-[24rem] overflow-y-auto p-2">
                  <div
                    v-if="showModelOptionsLoading"
                    data-model-picker-state="loading"
                    role="status"
                    class="rounded-lg border border-dashed px-3 py-6 text-center text-xs text-muted-foreground"
                  >
                    <div class="flex items-center justify-center gap-2">
                      <Spinner class="size-3.5" />
                      <span>{{ t('common.loading') }}</span>
                    </div>
                  </div>

                  <div
                    v-else-if="hasModelOptionsError"
                    data-model-picker-state="error"
                    role="alert"
                    class="rounded-lg border border-dashed px-3 py-6 text-center text-xs text-muted-foreground"
                  >
                    <div>{{ t('model.error.loadFailed') }}</div>
                    <DcButton
                      type="button"
                      variant="outline"
                      size="sm"
                      class="mt-3 h-7 px-3 text-xs"
                      @click="retryModelOptionsInitialization"
                    >
                      {{ t('common.retry') }}
                    </DcButton>
                  </div>

                  <div
                    v-else-if="filteredModelGroups.length === 0"
                    role="status"
                    class="rounded-lg border border-dashed px-3 py-6 text-center text-xs text-muted-foreground"
                  >
                    {{ t('chat.modelPicker.empty') }}
                  </div>

                  <div v-else class="space-y-3">
                    <div
                      v-for="group in filteredModelGroups"
                      :key="group.providerId"
                      class="space-y-1"
                    >
                      <div
                        class="px-2 text-[10px] font-medium uppercase tracking-[0.14em] text-muted-foreground"
                      >
                        {{ group.providerName }}
                      </div>

                      <div class="space-y-1">
                        <div
                          v-for="model in group.models"
                          :key="`${group.providerId}-${model.id}`"
                          class="flex items-center"
                        >
                          <button
                            type="button"
                            data-testid="model-option"
                            :data-provider-id="group.providerId"
                            :data-model-id="model.id"
                            :aria-pressed="isModelSelected(group.providerId, model.id)"
                            :title="model.id"
                            class="flex min-h-8 min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-start text-xs text-foreground hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring aria-pressed:bg-accent aria-pressed:text-accent-foreground"
                            @click="handleModelQuickSelect(group.providerId, model.id)"
                          >
                            <ModelIcon
                              :model-id="resolveModelIconId(group.providerId, model.id)"
                              custom-class="w-3.5 h-3.5 shrink-0"
                              :is-dark="themeStore.isDark"
                            />
                            <span class="min-w-0 flex-1 truncate font-medium">{{ model.id }}</span>
                            <Icon
                              v-if="isModelSelected(group.providerId, model.id)"
                              icon="lucide:check"
                              class="size-4 shrink-0"
                              aria-hidden="true"
                            />
                          </button>
                        </div>
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </PopoverContent>
        </Popover>

        <DcButton
          v-else
          variant="ghost"
          size="sm"
          class="h-6 min-w-14 shrink gap-1 px-2 text-xs text-muted-foreground hover:text-foreground"
          :disabled="true"
        >
          <ModelIcon
            :model-id="displayIconId"
            custom-class="w-3.5 h-3.5 shrink-0"
            :is-dark="themeStore.isDark"
          />
          <span class="max-w-[min(15rem,40vw)] truncate">{{ displayModelText }}</span>
        </DcButton>

        <Popover v-if="showReasoningOrchestrationControl" v-model:open="isOrchestrationPanelOpen">
          <PopoverTrigger as-child>
            <DcButton
              data-testid="orchestration-control"
              variant="ghost"
              size="sm"
              :class="[
                'composer-control h-6 min-w-8 shrink px-2 text-xs',
                proactiveCollaborationEnabled
                  ? 'bg-primary/10 text-[color:var(--text-primary)] ring-1 ring-inset ring-primary/30 hover:bg-primary/15 hover:text-[color:var(--text-primary)]'
                  : 'text-muted-foreground hover:text-foreground'
              ]"
              :tooltip="orchestrationControlTitle"
              :aria-label="orchestrationControlTitle"
              :aria-pressed="proactiveCollaborationEnabled"
            >
              <Icon
                :icon="proactiveCollaborationEnabled ? 'lucide:git-fork' : 'lucide:brain'"
                class="h-3.5 w-3.5 shrink-0"
              />
              <span class="composer-control-details">
                <span class="flex min-w-0 items-center gap-1 overflow-hidden">
                  <span class="truncate">{{ reasoningEffortDisplayLabel }}</span>
                  <Icon icon="lucide:chevron-down" class="size-3 shrink-0" />
                </span>
              </span>
            </DcButton>
          </PopoverTrigger>

          <PopoverContent align="start" class="w-[19rem] overflow-hidden p-0">
            <div class="px-2 py-2">
              <div v-if="showReasoningEffort && effortOptions.length > 0">
                <div class="px-2 pb-1 text-[11px] font-medium text-muted-foreground">
                  {{ t('settings.model.modelConfig.reasoningEffort.label') }}
                </div>
                <div class="space-y-0.5">
                  <button
                    v-for="option in effortOptions"
                    :key="option.value"
                    type="button"
                    :data-reasoning-effort="option.value"
                    :aria-pressed="effectiveReasoningEffortValue === option.value"
                    :class="[
                      'flex w-full items-center rounded-md px-2 py-1.5 text-left text-xs transition-colors',
                      effectiveReasoningEffortValue === option.value
                        ? 'bg-muted/60 text-foreground'
                        : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                    ]"
                    @click="onReasoningEffortSelect(option.value)"
                  >
                    <span class="flex-1">{{ option.label }}</span>
                    <Icon
                      v-if="effectiveReasoningEffortValue === option.value"
                      icon="lucide:check"
                      class="h-3.5 w-3.5"
                    />
                  </button>
                </div>
              </div>
              <div v-else class="px-2 py-1.5 text-xs text-muted-foreground">
                {{ t('chat.advancedSettings.useDefault') }}
              </div>
            </div>

            <div v-if="showOrchestrationControl" class="border-t px-3 py-3">
              <div class="flex items-center justify-between gap-3">
                <div class="flex min-w-0 items-center gap-2">
                  <Icon icon="lucide:git-fork" class="h-4 w-4 shrink-0" />
                  <span class="text-sm font-medium">{{
                    t('chat.orchestration.proactive.title')
                  }}</span>
                </div>
                <Switch
                  data-testid="proactive-collaboration-toggle"
                  :model-value="proactiveCollaborationEnabled"
                  :disabled="proactiveSwitchDisabled"
                  :aria-label="t('chat.orchestration.proactive.title')"
                  @update:model-value="onProactiveCollaborationToggle(Boolean($event))"
                />
              </div>
              <p class="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">
                {{ t('chat.orchestration.proactive.description') }}
              </p>
              <p
                v-if="orchestrationCapabilityMessage"
                data-testid="orchestration-capability-message"
                class="mt-1.5 text-[11px] leading-relaxed text-amber-600 dark:text-amber-400"
              >
                {{ orchestrationCapabilityMessage }}
              </p>
            </div>
          </PopoverContent>
        </Popover>
      </div>

      <div class="flex shrink-0 items-center gap-1">
        <div
          v-if="contextOccupancy"
          data-testid="context-occupancy"
          :data-freshness="contextOccupancy.freshness"
          :data-source="contextOccupancy.source"
          :title="contextOccupancyTitle"
          :aria-label="contextOccupancyTitle"
          tabindex="0"
          class="composer-control flex h-6 min-w-8 items-center rounded-md px-2 text-xs text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Icon
            :icon="contextOccupancy.freshness === 'stale' ? 'lucide:clock-3' : 'lucide:gauge'"
            class="size-3.5 shrink-0"
          />
          <span class="composer-control-details">
            <span class="flex min-w-0 items-center gap-1.5 overflow-hidden">
              <span
                class="h-1.5 w-10 shrink-0 overflow-hidden rounded-full bg-muted-foreground/20 ring-1 ring-inset ring-border"
              >
                <span
                  :class="['block h-full rounded-full', contextOccupancyFillClass]"
                  :style="{ width: contextOccupancyFillWidth }"
                />
              </span>
              <span class="tabular-nums">{{ contextOccupancyPercent }}</span>
            </span>
          </span>
        </div>

        <AcpSessionStatus
          v-if="isAcpAgent && activeAcpSessionId && activeAcpAgentId"
          :session-id="activeAcpSessionId"
          :agent-id="activeAcpAgentId"
        />

        <Popover v-if="isAcpAgent && acpOverflowOptions.length > 0">
          <PopoverTrigger as-child>
            <DcButton
              variant="ghost"
              size="sm"
              class="composer-control acp-overflow-button h-6 min-w-8 px-2 text-xs text-muted-foreground hover:text-foreground"
              :tooltip="t('chat.advancedSettings.button')"
              :aria-label="t('chat.advancedSettings.button')"
            >
              <Icon icon="lucide:settings-2" class="h-3.5 w-3.5" />
              <span class="composer-control-details">
                <span class="min-w-0 truncate">{{ t('chat.advancedSettings.button') }}</span>
              </span>
            </DcButton>
          </PopoverTrigger>

          <PopoverContent align="end" class="w-[18rem] p-0">
            <div class="border-b px-3 py-3">
              <div class="text-sm font-medium">{{ t('chat.advancedSettings.title') }}</div>
            </div>

            <div class="dc-overscroll-contain max-h-[24rem] space-y-3 overflow-y-auto px-3 py-3">
              <div
                v-for="option in acpOverflowOptions"
                :key="option.id"
                :data-option-id="option.id"
                class="acp-overflow-option flex items-center justify-between gap-3"
              >
                <label class="min-w-0 flex-1 truncate text-xs font-medium">
                  {{ option.label }}
                </label>

                <Select
                  v-if="option.type === 'select'"
                  :model-value="String(option.currentValue)"
                  @update:model-value="onAcpSelectOption(option.id, $event as string)"
                >
                  <SelectTrigger
                    :disabled="acpConfigReadOnly || isAcpOptionSaving(option.id)"
                    class="h-8 w-[9rem] text-xs"
                    :aria-label="option.label"
                  >
                    <span class="truncate">{{ getAcpOptionDisplayValue(option) }}</span>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem
                      v-for="entry in option.options ?? []"
                      :key="`${option.id}-${entry.value}`"
                      :value="entry.value"
                    >
                      {{ entry.value }}
                    </SelectItem>
                  </SelectContent>
                </Select>

                <DcButton
                  v-else
                  type="button"
                  variant="outline"
                  size="sm"
                  class="h-8 min-w-[6rem] text-xs"
                  :disabled="acpConfigReadOnly || isAcpOptionSaving(option.id)"
                  :aria-label="option.label"
                  @click="onAcpBooleanOption(option.id, !Boolean(option.currentValue))"
                >
                  <span class="truncate">{{ getAcpOptionDisplayValue(option) }}</span>
                </DcButton>
              </div>
            </div>
          </PopoverContent>
        </Popover>

        <SessionSettingsPopover
          :show-system-prompt-section="showSystemPromptSection"
          :system-prompt-options="systemPromptMenuOptions"
          :selected-system-prompt-id="selectedSystemPromptId"
          :show-custom-system-prompt-badge="selectedSystemPromptId === '__custom__'"
          :subagents-available="orchestrationCapability?.available === true"
          @select-system-prompt="onSystemPromptSelect"
          @open-change="handleSessionPanelOpenChange"
        >
          <template #generation-settings>
            <Collapsible
              v-if="!isAcpAgent && generationSettingsModel"
              v-model:open="isGenerationSettingsExpanded"
              class="border-b"
            >
              <CollapsibleTrigger as-child>
                <button
                  type="button"
                  data-testid="generation-settings-trigger"
                  class="flex w-full items-center gap-3 px-3 py-3 text-left transition-colors hover:bg-muted/40"
                >
                  <Icon
                    icon="lucide:sliders-horizontal"
                    class="h-4 w-4 shrink-0 text-muted-foreground"
                  />
                  <span class="min-w-0 flex-1">
                    <span class="block text-xs font-medium">{{ t('settings.model.title') }}</span>
                    <span class="block truncate text-[11px] text-muted-foreground">
                      {{ generationSettingsModelText }}
                    </span>
                  </span>
                  <Icon
                    icon="lucide:chevron-down"
                    :class="[
                      'h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform',
                      isGenerationSettingsExpanded ? 'rotate-180' : ''
                    ]"
                  />
                </button>
              </CollapsibleTrigger>

              <CollapsibleContent>
                <div class="space-y-4 px-3 pb-3 pt-1">
                  <div
                    v-if="!isGenerationSettingsReady"
                    class="rounded-lg border border-dashed px-3 py-6 text-center text-xs text-muted-foreground"
                  >
                    {{ t('common.loading') }}
                  </div>

                  <div v-else-if="localSettings" class="space-y-4">
                    <TooltipProvider :delay-duration="200">
                      <GenerationParameterLoadingSkeleton
                        v-if="temperatureControl.mode === 'loading'"
                      />

                      <div
                        v-if="!showOpenAIMediaGenerationSettings && showTemperatureControl"
                        class="space-y-1.5"
                      >
                        <label class="text-xs font-medium">{{
                          t('chat.advancedSettings.temperature')
                        }}</label>
                        <div class="flex items-center gap-2">
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="temperature"
                            data-setting-action="decrement"
                            :aria-label="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.temperature')
                              })
                            "
                            :disabled="isTemperatureFixed || hasNumericInputError('temperature')"
                            @click="stepTemperature(-1)"
                            :tooltip="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.temperature')
                              })
                            "
                          >
                            <Icon icon="lucide:minus" class="h-3 w-3" />
                          </DcButton>
                          <Input
                            :class="[
                              'h-8 flex-1 text-xs tabular-nums',
                              hasNumericInputError('temperature') ? 'border-destructive' : ''
                            ]"
                            data-setting-control="temperature"
                            :aria-label="t('chat.advancedSettings.temperature')"
                            :aria-describedby="
                              getNumericInputErrorMessage('temperature')
                                ? `${numericErrorId}-temperature`
                                : undefined
                            "
                            type="number"
                            :step="TEMPERATURE_STEP"
                            :disabled="isTemperatureFixed"
                            :aria-invalid="hasNumericInputError('temperature')"
                            :model-value="temperatureInputValue"
                            @focus="startNumericInputEdit('temperature')"
                            @update:model-value="onTemperatureInput"
                            @blur="commitTemperatureInput"
                            @keydown.enter.prevent="commitTemperatureInput"
                          />
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="temperature"
                            data-setting-action="increment"
                            :aria-label="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.temperature')
                              })
                            "
                            :disabled="isTemperatureFixed || hasNumericInputError('temperature')"
                            @click="stepTemperature(1)"
                            :tooltip="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.temperature')
                              })
                            "
                          >
                            <Icon icon="lucide:plus" class="h-3 w-3" />
                          </DcButton>
                        </div>
                        <p v-if="temperaturePolicyHint" class="text-[11px] text-muted-foreground">
                          {{ temperaturePolicyHint }}
                        </p>
                        <p
                          v-if="getNumericInputErrorMessage('temperature')"
                          :id="`${numericErrorId}-temperature`"
                          role="alert"
                          class="text-[11px] text-destructive"
                        >
                          {{ getNumericInputErrorMessage('temperature') }}
                        </p>
                      </div>

                      <div v-if="showTopPControl" class="space-y-1.5">
                        <div class="flex items-center gap-1.5">
                          <label class="text-xs font-medium">{{
                            t('chat.advancedSettings.topP')
                          }}</label>
                          <Tooltip>
                            <TooltipTrigger as-child>
                              <button
                                type="button"
                                class="inline-flex h-4 w-4 items-center justify-center rounded-full text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                                :aria-label="t('chat.advancedSettings.topPDescription')"
                              >
                                <Icon icon="lucide:help-circle" class="h-3.5 w-3.5" />
                              </button>
                            </TooltipTrigger>
                            <TooltipContent
                              side="top"
                              align="start"
                              class="z-[var(--dc-z-popover)] max-w-80 text-xs"
                            >
                              {{ t('chat.advancedSettings.topPDescription') }}
                            </TooltipContent>
                          </Tooltip>
                        </div>
                        <div class="flex items-center gap-2">
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="topP"
                            data-setting-action="decrement"
                            :aria-label="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.topP')
                              })
                            "
                            :disabled="
                              isTopPFixed || hasNumericInputError('topP') || topPDecreaseDisabled
                            "
                            @click="stepTopP(-1)"
                            :tooltip="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.topP')
                              })
                            "
                          >
                            <Icon icon="lucide:minus" class="h-3 w-3" />
                          </DcButton>
                          <Input
                            :class="[
                              'h-8 flex-1 text-xs tabular-nums',
                              hasNumericInputError('topP') ? 'border-destructive' : ''
                            ]"
                            data-setting-control="topP"
                            :aria-label="t('chat.advancedSettings.topP')"
                            :aria-describedby="
                              getNumericInputErrorMessage('topP')
                                ? `${numericErrorId}-topP`
                                : undefined
                            "
                            type="number"
                            :step="TOP_P_STEP"
                            :min="TOP_P_MIN"
                            :max="TOP_P_MAX"
                            :disabled="isTopPFixed"
                            :aria-invalid="hasNumericInputError('topP')"
                            :placeholder="t('chat.advancedSettings.useDefault')"
                            :model-value="topPInputValue"
                            @focus="startNumericInputEdit('topP')"
                            @update:model-value="onTopPInput"
                            @blur="commitTopPInput"
                            @keydown.enter.prevent="commitTopPInput"
                          />
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="topP"
                            data-setting-action="increment"
                            :aria-label="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.topP')
                              })
                            "
                            :disabled="
                              isTopPFixed || hasNumericInputError('topP') || topPIncreaseDisabled
                            "
                            @click="stepTopP(1)"
                            :tooltip="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.topP')
                              })
                            "
                          >
                            <Icon icon="lucide:plus" class="h-3 w-3" />
                          </DcButton>
                        </div>
                        <p v-if="topPPolicyHint" class="text-[11px] text-muted-foreground">
                          {{ topPPolicyHint }}
                        </p>
                        <p
                          v-if="getNumericInputErrorMessage('topP')"
                          :id="`${numericErrorId}-topP`"
                          role="alert"
                          class="text-[11px] text-destructive"
                        >
                          {{ getNumericInputErrorMessage('topP') }}
                        </p>
                      </div>

                      <div v-if="!showOpenAIMediaGenerationSettings" class="space-y-1.5">
                        <label class="text-xs font-medium">{{
                          t('chat.advancedSettings.contextLength')
                        }}</label>
                        <div class="flex items-center gap-2">
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="contextLength"
                            data-setting-action="decrement"
                            :aria-label="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.contextLength')
                              })
                            "
                            :disabled="
                              hasNumericInputError('contextLength') ||
                              localSettings.contextLength <= 0
                            "
                            @click="stepContextLength(-1)"
                            :tooltip="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.contextLength')
                              })
                            "
                          >
                            <Icon icon="lucide:minus" class="h-3 w-3" />
                          </DcButton>
                          <Input
                            :class="[
                              'h-8 flex-1 text-xs tabular-nums',
                              hasNumericInputError('contextLength') ? 'border-destructive' : ''
                            ]"
                            data-setting-control="contextLength"
                            :aria-label="t('chat.advancedSettings.contextLength')"
                            :aria-describedby="
                              getNumericInputErrorMessage('contextLength')
                                ? `${numericErrorId}-contextLength`
                                : undefined
                            "
                            type="number"
                            :step="CONTEXT_LENGTH_STEP"
                            :aria-invalid="hasNumericInputError('contextLength')"
                            :model-value="contextLengthInputValue"
                            @focus="startNumericInputEdit('contextLength')"
                            @update:model-value="onContextLengthInput"
                            @blur="commitContextLengthInput"
                            @keydown.enter.prevent="commitContextLengthInput"
                          />
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="contextLength"
                            data-setting-action="increment"
                            :aria-label="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.contextLength')
                              })
                            "
                            :disabled="hasNumericInputError('contextLength')"
                            @click="stepContextLength(1)"
                            :tooltip="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.contextLength')
                              })
                            "
                          >
                            <Icon icon="lucide:plus" class="h-3 w-3" />
                          </DcButton>
                        </div>
                        <p
                          v-if="getNumericInputErrorMessage('contextLength')"
                          :id="`${numericErrorId}-contextLength`"
                          role="alert"
                          class="text-[11px] text-destructive"
                        >
                          {{ getNumericInputErrorMessage('contextLength') }}
                        </p>
                      </div>

                      <div
                        v-if="!showOpenAIMediaGenerationSettings && !usesChatGPTPlan"
                        class="space-y-1.5"
                      >
                        <label class="text-xs font-medium">{{
                          t('chat.advancedSettings.maxTokens')
                        }}</label>
                        <div class="flex items-center gap-2">
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="maxTokens"
                            data-setting-action="decrement"
                            :aria-label="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.maxTokens')
                              })
                            "
                            :disabled="
                              hasNumericInputError('maxTokens') || localSettings.maxTokens <= 0
                            "
                            @click="stepMaxTokens(-1)"
                            :tooltip="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.maxTokens')
                              })
                            "
                          >
                            <Icon icon="lucide:minus" class="h-3 w-3" />
                          </DcButton>
                          <Input
                            :class="[
                              'h-8 flex-1 text-xs tabular-nums',
                              hasNumericInputError('maxTokens') ? 'border-destructive' : ''
                            ]"
                            data-setting-control="maxTokens"
                            :aria-label="t('chat.advancedSettings.maxTokens')"
                            :aria-describedby="
                              getNumericInputErrorMessage('maxTokens')
                                ? `${numericErrorId}-maxTokens`
                                : undefined
                            "
                            type="number"
                            :step="MAX_TOKENS_STEP"
                            :aria-invalid="hasNumericInputError('maxTokens')"
                            :model-value="maxTokensInputValue"
                            @focus="startNumericInputEdit('maxTokens')"
                            @update:model-value="onMaxTokensInput"
                            @blur="commitMaxTokensInput"
                            @keydown.enter.prevent="commitMaxTokensInput"
                          />
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="maxTokens"
                            data-setting-action="increment"
                            :aria-label="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.maxTokens')
                              })
                            "
                            :disabled="hasNumericInputError('maxTokens')"
                            @click="stepMaxTokens(1)"
                            :tooltip="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.maxTokens')
                              })
                            "
                          >
                            <Icon icon="lucide:plus" class="h-3 w-3" />
                          </DcButton>
                        </div>
                        <p
                          v-if="getNumericInputErrorMessage('maxTokens')"
                          :id="`${numericErrorId}-maxTokens`"
                          role="alert"
                          class="text-[11px] text-destructive"
                        >
                          {{ getNumericInputErrorMessage('maxTokens') }}
                        </p>
                      </div>

                      <div class="space-y-1.5">
                        <label class="text-xs font-medium">{{
                          t('settings.model.modelConfig.timeout.label')
                        }}</label>
                        <div class="flex items-center gap-2">
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="timeout"
                            data-setting-action="decrement"
                            :aria-label="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('settings.model.modelConfig.timeout.label')
                              })
                            "
                            :disabled="
                              hasNumericInputError('timeout') ||
                              (localSettings.timeout ?? 0) <= TIMEOUT_MIN
                            "
                            @click="stepTimeout(-1)"
                            :tooltip="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('settings.model.modelConfig.timeout.label')
                              })
                            "
                          >
                            <Icon icon="lucide:minus" class="h-3 w-3" />
                          </DcButton>
                          <Input
                            :class="[
                              'h-8 flex-1 text-xs tabular-nums',
                              hasNumericInputError('timeout') ? 'border-destructive' : ''
                            ]"
                            data-setting-control="timeout"
                            :aria-label="t('settings.model.modelConfig.timeout.label')"
                            :aria-describedby="
                              getNumericInputErrorMessage('timeout')
                                ? `${numericErrorId}-timeout`
                                : undefined
                            "
                            type="number"
                            :step="TIMEOUT_STEP"
                            :min="TIMEOUT_MIN"
                            :max="TIMEOUT_MAX"
                            :aria-invalid="hasNumericInputError('timeout')"
                            :model-value="timeoutInputValue"
                            @focus="startNumericInputEdit('timeout')"
                            @update:model-value="onTimeoutInput"
                            @blur="commitTimeoutInput"
                            @keydown.enter.prevent="commitTimeoutInput"
                          />
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="timeout"
                            data-setting-action="increment"
                            :aria-label="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('settings.model.modelConfig.timeout.label')
                              })
                            "
                            :disabled="
                              hasNumericInputError('timeout') ||
                              (localSettings.timeout ?? 0) >= TIMEOUT_MAX
                            "
                            @click="stepTimeout(1)"
                          >
                            <Icon icon="lucide:plus" class="h-3 w-3" />
                          </DcButton>
                        </div>
                        <p
                          v-if="getNumericInputErrorMessage('timeout')"
                          :id="`${numericErrorId}-timeout`"
                          role="alert"
                          class="text-[11px] text-destructive"
                        >
                          {{ getNumericInputErrorMessage('timeout') }}
                        </p>
                      </div>

                      <OpenAIImageGenerationSettingsFields
                        v-if="showOpenAIImageGenerationSettings"
                        density="compact"
                        :model-value="localSettings.imageGeneration"
                        @update:model-value="onImageGenerationSettingsUpdate"
                      />

                      <OpenAIVideoGenerationSettingsFields
                        v-if="showOpenAIVideoGenerationSettings"
                        density="compact"
                        :model-value="localSettings.videoGeneration"
                        @update:model-value="onVideoGenerationSettingsUpdate"
                      />

                      <div
                        v-if="!showOpenAIMediaGenerationSettings && showReasoningVisibility"
                        class="space-y-1.5"
                      >
                        <label class="text-xs font-medium">{{
                          t('settings.model.modelConfig.reasoningVisibility.label')
                        }}</label>
                        <Select
                          :model-value="
                            localSettings.reasoningVisibility ??
                            reasoningVisibilityOptions[0]?.value
                          "
                          @update:model-value="onReasoningVisibilitySelect($event as string)"
                        >
                          <SelectTrigger
                            :aria-label="t('settings.model.modelConfig.reasoningVisibility.label')"
                            class="h-8 text-xs"
                          >
                            <SelectValue
                              :placeholder="
                                t('settings.model.modelConfig.reasoningVisibility.placeholder')
                              "
                            />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem
                              v-for="option in reasoningVisibilityOptions"
                              :key="option.value"
                              :value="option.value"
                            >
                              {{ option.label }}
                            </SelectItem>
                          </SelectContent>
                        </Select>
                      </div>

                      <div
                        v-if="!showOpenAIMediaGenerationSettings && showVerbosity"
                        class="space-y-1.5"
                      >
                        <label class="text-xs font-medium">{{
                          t('settings.model.modelConfig.verbosity.label')
                        }}</label>
                        <Select
                          :model-value="localSettings.verbosity ?? verbosityOptions[0]?.value"
                          @update:model-value="onVerbositySelect($event as string)"
                        >
                          <SelectTrigger
                            :aria-label="t('settings.model.modelConfig.verbosity.label')"
                            class="h-8 text-xs"
                          >
                            <SelectValue
                              :placeholder="t('settings.model.modelConfig.verbosity.placeholder')"
                            />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem
                              v-for="option in verbosityOptions"
                              :key="option.value"
                              :value="option.value"
                            >
                              {{ option.label }}
                            </SelectItem>
                          </SelectContent>
                        </Select>
                      </div>

                      <div
                        v-if="!showOpenAIMediaGenerationSettings && showThinkingBudget"
                        class="space-y-1.5"
                      >
                        <div class="flex items-center justify-between">
                          <label class="text-xs font-medium">{{
                            t('chat.advancedSettings.thinkingBudget')
                          }}</label>
                          <div class="flex items-center gap-2">
                            <span
                              v-if="thinkingBudgetHint"
                              class="text-[11px] text-muted-foreground"
                            >
                              {{ thinkingBudgetHint }}
                            </span>
                            <Switch
                              data-setting-control="thinkingBudget-toggle"
                              :model-value="isThinkingBudgetEnabled"
                              :aria-label="
                                t('chat.advancedSettings.toggleValue', {
                                  label: t('chat.advancedSettings.thinkingBudget')
                                })
                              "
                              @update:model-value="onThinkingBudgetToggle(Boolean($event))"
                            />
                          </div>
                        </div>
                        <div v-if="isThinkingBudgetEnabled" class="flex items-center gap-2">
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="thinkingBudget"
                            data-setting-action="decrement"
                            :aria-label="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.thinkingBudget')
                              })
                            "
                            :disabled="
                              hasNumericInputError('thinkingBudget') ||
                              (localSettings.thinkingBudget ?? 0) <= thinkingBudgetMin
                            "
                            @click="stepThinkingBudget(-1)"
                            :tooltip="
                              t('chat.advancedSettings.decreaseValue', {
                                label: t('chat.advancedSettings.thinkingBudget')
                              })
                            "
                          >
                            <Icon icon="lucide:minus" class="h-3 w-3" />
                          </DcButton>
                          <Input
                            :class="[
                              'h-8 flex-1 text-xs tabular-nums',
                              hasNumericInputError('thinkingBudget') ? 'border-destructive' : ''
                            ]"
                            data-setting-control="thinkingBudget"
                            :aria-label="t('chat.advancedSettings.thinkingBudget')"
                            :aria-describedby="
                              getNumericInputErrorMessage('thinkingBudget')
                                ? `${numericErrorId}-thinkingBudget`
                                : undefined
                            "
                            type="number"
                            :step="THINKING_BUDGET_STEP"
                            :aria-invalid="hasNumericInputError('thinkingBudget')"
                            :model-value="thinkingBudgetInputValue"
                            @focus="startNumericInputEdit('thinkingBudget')"
                            @update:model-value="onThinkingBudgetInput"
                            @blur="commitThinkingBudgetInput"
                            @keydown.enter.prevent="commitThinkingBudgetInput"
                          />
                          <DcButton
                            variant="outline"
                            size="icon"
                            class="h-8 w-8 shrink-0"
                            data-setting-control="thinkingBudget"
                            data-setting-action="increment"
                            :aria-label="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.thinkingBudget')
                              })
                            "
                            :disabled="
                              hasNumericInputError('thinkingBudget') ||
                              (localSettings.thinkingBudget ?? 0) >= thinkingBudgetMax
                            "
                            @click="stepThinkingBudget(1)"
                            :tooltip="
                              t('chat.advancedSettings.increaseValue', {
                                label: t('chat.advancedSettings.thinkingBudget')
                              })
                            "
                          >
                            <Icon icon="lucide:plus" class="h-3 w-3" />
                          </DcButton>
                        </div>
                        <p
                          v-if="getNumericInputErrorMessage('thinkingBudget')"
                          :id="`${numericErrorId}-thinkingBudget`"
                          role="alert"
                          class="text-[11px] text-destructive"
                        >
                          {{ getNumericInputErrorMessage('thinkingBudget') }}
                        </p>
                      </div>
                    </TooltipProvider>
                  </div>
                </div>
              </CollapsibleContent>
            </Collapsible>
          </template>
        </SessionSettingsPopover>

        <DropdownMenu v-if="!isAcpAgent">
          <DropdownMenuTrigger as-child>
            <DcButton
              variant="ghost"
              size="sm"
              :class="[
                'composer-control h-6 min-w-8 px-2 text-xs',
                permissionMode === 'full_access'
                  ? 'text-orange-500 hover:text-orange-600'
                  : permissionMode === 'auto_approve'
                    ? 'text-[color:var(--text-primary)] hover:text-[color:var(--text-primary)]'
                    : 'text-muted-foreground hover:text-foreground'
              ]"
              :aria-label="permissionModeLabel"
              :title="permissionModeLabel"
            >
              <Icon :icon="permissionIcon" class="w-3.5 h-3.5" />
              <span class="composer-control-details">
                <span class="flex min-w-0 items-center gap-1 overflow-hidden">
                  <span class="truncate">{{ permissionModeLabel }}</span>
                  <Icon icon="lucide:chevron-down" class="size-3 shrink-0" />
                </span>
              </span>
            </DcButton>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" class="min-w-48">
            <DropdownMenuItem
              v-for="option in permissionOptions"
              :key="option.value"
              class="gap-2 text-xs py-1.5 px-2"
              @select="selectPermissionMode(option.value)"
            >
              <Icon :icon="option.icon" :class="['h-3.5 w-3.5 shrink-0', option.iconClass]" />
              <span class="flex-1">{{ option.label }}</span>
              <Icon
                v-if="permissionMode === option.value"
                icon="lucide:check"
                class="h-3.5 w-3.5 shrink-0"
              />
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { useChatSessionStore } from '@/features/chat-session/store'
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger
} from '@shadcn/components/ui/dropdown-menu'
import { Input } from '@shadcn/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@shadcn/components/ui/popover'
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger
} from '@shadcn/components/ui/tooltip'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@shadcn/components/ui/select'
import { Switch } from '@shadcn/components/ui/switch'
import { Spinner } from '@shadcn/components/ui/spinner'
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger
} from '@shadcn/components/ui/collapsible'
import type { SystemPrompt } from '@shared/types/prompt'
import type { AcpConfigOption } from '@shared/types/acp'
import type { RENDERER_MODEL_META } from '@shared/types/provider'
import type {
  DeepChatAgentConfig,
  PermissionMode,
  SessionGenerationSettings
} from '@shared/types/agent-interface'
import { normalizeDeepChatSubagentConfig } from '@shared/lib/deepchatSubagents'
import {
  getReasoningEffectiveEnabledForProvider,
  hasAnthropicReasoningToggle,
  getReasoningEffortDefault,
  type ReasoningPortrait
} from '@shared/types/model-db'
import {
  normalizeLegacyThinkingBudgetValue,
  parseFiniteNumericValue,
  toValidNonNegativeInteger,
  type GenerationNumericField,
  validateGenerationNumericField
} from '@shared/utils/generationSettingsValidation'
import {
  AGENT_REQUEST_MAX_OUTPUT_TOKENS_CAP,
  DEFAULT_MODEL_MAX_TOKENS,
  DEFAULT_MODEL_TIMEOUT,
  MODEL_TIMEOUT_MAX_MS,
  MODEL_TIMEOUT_MIN_MS,
  resolveModelTokenLimits
} from '@shared/modelConfigDefaults'
import { normalizeImageGenerationOptions } from '@shared/imageGenerationSettings'
import { normalizeVideoGenerationOptions } from '@shared/videoGenerationSettings'
import { resolvePreferredChatModel, type ChatModelSelection } from '@/lib/chatModelSelection'
import {
  getReasoningEffortOptions,
  getReasoningVisibilityOptions,
  getVerbosityOptions,
  hasThinkingBudgetSupport,
  normalizeReasoningEffort,
  normalizeReasoningVisibility,
  normalizeVerbosity,
  supportsReasoningEffort,
  supportsVerbosity
} from './composables/chatStatusBarReasoningOptions'
import { useGenerationNumericInputs } from './composables/useGenerationNumericInputs'
import AcpSessionStatus from '@/components/acp/AcpSessionStatus.vue'
import { useAcpExtensionsStore } from '@/stores/acpExtensions'
import SessionSettingsPopover from '@/components/chat-input/McpIndicator.vue'
import ModelIcon from '@/components/icons/ModelIcon.vue'
import { resolveModelIconKey } from '@/components/icons/modelIconRegistry'
import OpenAIImageGenerationSettingsFields from '@/components/settings/OpenAIImageGenerationSettingsFields.vue'
import OpenAIVideoGenerationSettingsFields from '@/components/settings/OpenAIVideoGenerationSettingsFields.vue'
import { createConfigClient } from '@api/ConfigClient'
import { createModelClient } from '@api/ModelClient'
import { createOnboardingClient } from '@api/OnboardingClient'
import { createProviderClient } from '@api/ProviderClient'
import { createSessionClient } from '@api/SessionClient'
import { createOrchestrationClient } from '@api/OrchestrationClient'
import { requestGuidedOnboardingResume } from '@/lib/onboardingResume'
import { useModelStore } from '@/stores/modelStore'
import { useProviderStore } from '@/stores/providerStore'
import { useThemeStore } from '@/stores/theme'
import { useAgentStore } from '@/stores/ui/agent'
import { useDraftStore } from '@/stores/ui/draft'
import { useProjectStore } from '@/stores/ui/project'
import { useSessionStore } from '@/stores/ui/session'
import { scheduleStartupDeferredTask } from '@/lib/startupDeferred'
import {
  isAcpModelOption,
  useChatStatusBarAcpConfig
} from './composables/useChatStatusBarAcpConfig'
import GenerationParameterLoadingSkeleton from '@/components/GenerationParameterLoadingSkeleton.vue'
import {
  useModelCapabilities,
  type RendererModelCapabilities
} from '@/composables/useModelCapabilities'
import type { OrchestrationCapability } from '@shared/orchestration/policy'

const props = withDefaults(
  defineProps<{
    acpDraftSessionId?: string | null
    showAgentBadge?: boolean
    maxWidthClass?: string
  }>(),
  {
    acpDraftSessionId: null,
    showAgentBadge: true,
    maxWidthClass: 'max-w-2xl'
  }
)

type ModelSelection = {
  providerId: string
  modelId: string
}

const isSameModelSelection = (
  left: ModelSelection | null | undefined,
  right: ModelSelection | null | undefined
): boolean =>
  Boolean(left && right && left.providerId === right.providerId && left.modelId === right.modelId)

type SystemPromptOption = {
  id: string
  label: string
  content: string
  disabled?: boolean
}

type GroupedModelList = {
  providerId: string
  providerName: string
  models: RENDERER_MODEL_META[]
}

const TEMPERATURE_STEP = 0.1
const TOP_P_STEP = 0.1
const TOP_P_MIN = 0.1
const TOP_P_MAX = 1
const CONTEXT_LENGTH_STEP = 1024
const MAX_TOKENS_STEP = 128
const TIMEOUT_STEP = 1000
const TIMEOUT_MIN = MODEL_TIMEOUT_MIN_MS
const TIMEOUT_MAX = MODEL_TIMEOUT_MAX_MS
const THINKING_BUDGET_STEP = 128

const themeStore = useThemeStore()
const modelStore = useModelStore()
const providerStore = useProviderStore()
const agentStore = useAgentStore()
const sessionStore = useSessionStore()
const chatSessionStore = useChatSessionStore()
const draftStore = useDraftStore()
const projectStore = useProjectStore()
const configClient = createConfigClient()
const modelClient = createModelClient()
const onboardingClient = createOnboardingClient()
const providerClient = createProviderClient()
const sessionClient = createSessionClient()
const orchestrationClient = createOrchestrationClient()
const { locale, t } = useI18n()
const numericErrorId = useId()

const draftModelSelection = ref<ModelSelection | null>(null)
const permissionMode = ref<PermissionMode>('full_access')
const localSettings = ref<SessionGenerationSettings | null>(null)
const modelRawMaxTokens = ref<number | null>(null)
const persistedMaxTokens = ref<number | null>(null)
const loadedSettingsSelection = ref<ModelSelection | null>(null)
const systemPromptList = ref<SystemPrompt[]>([])
const isModelPanelOpen = ref(false)
const isOrchestrationPanelOpen = ref(false)
const orchestrationCapability = ref<OrchestrationCapability | null>(null)
const isOrchestrationCapabilityLoading = ref(false)
const orchestrationCapabilityLoadFailed = ref(false)
const isOrchestrationPolicySaving = ref(false)
const isGenerationSettingsExpanded = ref(false)
const isSessionSettingsPanelOpen = ref(false)
const modelConfigStale = ref(false)
let unsubscribeModelConfigChange: (() => void) | null = null
let unsubscribeModelsChanged: (() => void) | null = null
const modelSearchKeyword = ref('')

const modelCapabilities = useModelCapabilities()
const capabilityReasoningPortrait = computed(
  () => modelCapabilities.reasoningPortrait.value as ReasoningPortrait | null
)
const capabilitySupportsReasoning = computed(() => modelCapabilities.supportsReasoning.value)
const capabilityProviderId = computed(
  () =>
    modelCapabilities.identity.value?.providerId ?? effectiveModelSelection.value?.providerId ?? ''
)

let draftModelSyncToken = 0
let permissionSyncToken = 0
let generationSyncToken = 0
let generationSyncQueued = false
let generationPersistTimer: ReturnType<typeof setTimeout> | null = null
let pendingGenerationPatch: Partial<SessionGenerationSettings> = {}
let generationPersistRequestToken = 0
let activeGenerationPersistRequests = 0
// This setup scope is per component instance; a remount gets a fresh guard.
let isChatStatusBarUnmounted = false
let skipNextDraftReasoningClears = false
let generationLocalRevision = 0
let orchestrationCapabilityRequestToken = 0
let orchestrationPolicyRequestToken = 0
let unsubscribeAcpConfigOptionsReady: (() => void) | null = null
let cancelAcpConfigSyncTask: (() => void) | null = null

const {
  numericInputDrafts,
  clearNumericInputError,
  setNumericInputError,
  resetNumericInputFieldState,
  resetNumericInputState,
  hasNumericInputError,
  hasNumericInputChanged,
  hasNumericInputEdits,
  activeNumericInput,
  numericInputErrors,
  startNumericInputEdit,
  setNumericInputDraft,
  stopNumericInputEdit,
  getNumericInputValue,
  getNumericInputErrorMessage
} = useGenerationNumericInputs({
  localSettings,
  thinkingBudgetRange: modelCapabilities.budgetRange,
  t,
  onDraftChange: () => {
    generationLocalRevision += 1
  }
})

const hasActiveSession = computed(() => sessionStore.hasActiveSession)
const availableAgents = computed(() => (Array.isArray(agentStore.agents) ? agentStore.agents : []))
const inferAgentType = (agentId: string | null | undefined): 'deepchat' | 'acp' | null => {
  if (!agentId) {
    return null
  }

  const matchedAgent = availableAgents.value.find((agent) => agent.id === agentId)
  const selectedAgent =
    agentStore.selectedAgent && agentStore.selectedAgent.id === agentId
      ? agentStore.selectedAgent
      : null
  const explicitType = matchedAgent?.agentType ?? matchedAgent?.type ?? selectedAgent?.type
  if (explicitType === 'deepchat' || explicitType === 'acp') {
    return explicitType
  }

  return agentId === 'deepchat' ? 'deepchat' : 'acp'
}

const resolveDeepChatAgentConfig = async (agentId: string): Promise<DeepChatAgentConfig> => {
  const config = await configClient.resolveDeepChatAgentConfig(agentId)
  if (config) {
    return config
  }

  const defaultSystemPrompt = (await configClient.getDefaultSystemPrompt()) ?? ''

  return normalizeDeepChatSubagentConfig({
    defaultModelPreset: undefined,
    systemPrompt: typeof defaultSystemPrompt === 'string' ? defaultSystemPrompt : '',
    permissionMode: 'full_access',
    disabledAgentTools: []
  })
}

const selectedAgentType = computed<'deepchat' | 'acp' | null>(() => {
  return inferAgentType(agentStore.selectedAgentId)
})
const selectedDeepChatAgentId = computed(() => {
  if (selectedAgentType.value === 'acp') {
    return null
  }
  return agentStore.selectedAgentId ?? 'deepchat'
})

type OrchestrationCapabilityTarget = { sessionId: string } | { agentId: string }

const executionAgentType = computed(() => {
  if (hasActiveSession.value) {
    return inferAgentType(sessionStore.activeSession?.agentId)
  }
  return selectedAgentType.value
})
const showOrchestrationControl = computed(() => executionAgentType.value === 'deepchat')
const orchestrationCapabilityTarget = computed<OrchestrationCapabilityTarget | null>(() => {
  if (!showOrchestrationControl.value) {
    return null
  }
  const sessionId = sessionStore.activeSessionId?.trim()
  if (sessionId) {
    return { sessionId }
  }
  const agentId = selectedDeepChatAgentId.value?.trim()
  return agentId ? { agentId } : null
})
const orchestrationCapabilityTargetKey = computed(() => {
  const target = orchestrationCapabilityTarget.value
  if (!target) {
    return null
  }
  return 'sessionId' in target ? `session:${target.sessionId}` : `agent:${target.agentId}`
})
const proactiveCollaborationEnabled = computed(() =>
  hasActiveSession.value
    ? sessionStore.activeSession?.orchestrationPolicy === 'proactive'
    : draftStore.orchestrationPolicy === 'proactive'
)
const proactiveSwitchDisabled = computed(
  () =>
    isOrchestrationPolicySaving.value ||
    (!proactiveCollaborationEnabled.value &&
      (isOrchestrationCapabilityLoading.value ||
        orchestrationCapabilityLoadFailed.value ||
        orchestrationCapability.value?.available !== true))
)
const orchestrationCapabilityMessage = computed(() => {
  if (orchestrationCapabilityLoadFailed.value) {
    return t('chat.orchestration.proactive.reasons.agent_policy_unavailable')
  }
  const capability = orchestrationCapability.value
  if (capability && !capability.available) {
    return t(`chat.orchestration.proactive.reasons.${capability.reason}`)
  }
  return ''
})

const isAcpAgent = computed(() => {
  if (hasActiveSession.value) {
    return sessionStore.activeSession?.providerId === 'acp'
  }
  return selectedAgentType.value === 'acp'
})

const acpExtensionsStore = useAcpExtensionsStore()
const contextOccupancy = computed(() => {
  const acp = activeAcpSessionId.value ? acpExtensionsStore.states[activeAcpSessionId.value] : null
  if (isAcpAgent.value && acp?.context && acp.context.size > 0)
    return {
      source: 'provider' as const,
      freshness: acp.connected && !acp.context.stale ? ('current' as const) : ('stale' as const),
      occupiedTokens: acp.context.used,
      contextWindowTokens: acp.context.size
    }
  const snapshot = sessionStore.activeContextOccupancy
  return hasActiveSession.value &&
    executionAgentType.value === 'deepchat' &&
    snapshot?.freshness !== 'unavailable'
    ? snapshot
    : null
})
const contextOccupancyRatio = computed(() => {
  const snapshot = contextOccupancy.value
  return snapshot ? snapshot.occupiedTokens / snapshot.contextWindowTokens : 0
})
const contextOccupancyPercent = computed(() => {
  const snapshot = contextOccupancy.value
  if (snapshot?.freshness === 'stale') return '—'
  const percent = `${Math.max(0, Math.round(contextOccupancyRatio.value * 100))}%`
  return snapshot?.source === 'estimated' ? `≈${percent}` : percent
})
const contextOccupancyFillWidth = computed(() =>
  contextOccupancy.value?.freshness === 'stale'
    ? '0%'
    : `${Math.min(100, Math.max(0, contextOccupancyRatio.value * 100))}%`
)
const contextOccupancyFillClass = computed(() => {
  if (contextOccupancy.value?.freshness === 'stale') return 'bg-muted-foreground/40'
  if (contextOccupancyRatio.value >= 1) return 'bg-destructive'
  if (contextOccupancyRatio.value >= 0.8) return 'bg-amber-500'
  return 'bg-primary/70'
})
const contextOccupancyNumberFormatter = computed(
  () =>
    new Intl.NumberFormat(locale.value, {
      notation: 'compact',
      maximumFractionDigits: 1
    })
)
const contextOccupancyTitle = computed(() => {
  const snapshot = contextOccupancy.value
  if (!snapshot) return ''
  const details = t('chat.contextOccupancy.details', {
    used: contextOccupancyNumberFormatter.value.format(snapshot.occupiedTokens),
    capacity: contextOccupancyNumberFormatter.value.format(snapshot.contextWindowTokens)
  })
  const source = t(`chat.contextOccupancy.${snapshot.source}`)
  const stale = snapshot.freshness === 'stale' ? ` · ${t('chat.contextOccupancy.stale')}` : ''
  return `${t('chat.contextOccupancy.label')}: ${details} · ${source}${stale}`
})

const activeAcpAgentId = computed(() => {
  if (hasActiveSession.value && sessionStore.activeSession?.providerId === 'acp') {
    return sessionStore.activeSession.modelId || null
  }
  const selectedAgentId = agentStore.selectedAgentId
  return selectedAgentType.value === 'acp' ? selectedAgentId : null
})

const activeAcpSessionId = computed(() => {
  if (hasActiveSession.value && sessionStore.activeSession?.providerId === 'acp') {
    return sessionStore.activeSessionId
  }
  const draftSessionId = props.acpDraftSessionId?.trim()
  return draftSessionId ? draftSessionId : null
})

const acpWorkspacePath = computed(() => {
  if (hasActiveSession.value && sessionStore.activeSession?.providerId === 'acp') {
    return sessionStore.activeSession.projectDir?.trim() || null
  }
  return projectStore.selectedProject?.path?.trim() || projectStore.defaultChatWorkspacePath || null
})

const lockedAcpModelId = computed(() => {
  if (hasActiveSession.value && sessionStore.activeSession?.providerId === 'acp') {
    return sessionStore.activeSession.modelId || null
  }
  const selectedAgentId = agentStore.selectedAgentId
  return selectedAgentType.value === 'acp' ? selectedAgentId : null
})

const isModelSelectionLocked = computed(() => isAcpAgent.value && Boolean(lockedAcpModelId.value))
const showModelPopover = computed(
  () => !isAcpAgent.value || Boolean(activeAcpSessionId.value || acpWorkspacePath.value)
)

const activeSessionSelection = computed<ModelSelection | null>(() => {
  const active = sessionStore.activeSession
  if (!active?.providerId || !active?.modelId) return null
  if (active.providerId !== 'acp') {
    if (
      providerStore.initialized &&
      !providerStore.providers.some((provider) => provider.id === active.providerId)
    )
      return null
    if (
      modelStore.initialized &&
      !modelStore.findChatSelectableModel(active.providerId, active.modelId)
    )
      return null
  }
  return {
    providerId: active.providerId,
    modelId: active.modelId
  }
})

const effectiveModelSelection = computed<ModelSelection | null>(() => {
  if (hasActiveSession.value) {
    return activeSessionSelection.value
  }
  if (isAcpAgent.value) {
    const agentId = agentStore.selectedAgentId
    return selectedAgentType.value === 'acp' && agentId
      ? { providerId: 'acp', modelId: agentId }
      : null
  }
  return draftModelSelection.value
})

const usesChatGPTPlan = computed(() => effectiveModelSelection.value?.providerId === 'chatgpt')
const temperatureControl = modelCapabilities.temperatureControl
const topPControl = modelCapabilities.topPControl
const isTemperatureFixed = computed(() => temperatureControl.value.mode === 'fixed')
const isTopPFixed = computed(() => topPControl.value.mode === 'fixed')
const temperaturePolicyHint = computed(() =>
  temperatureControl.value.mode === 'fixed'
    ? t('settings.model.temperatureFixedByPolicy', {
        value: temperatureControl.value.value
      })
    : ''
)
const topPPolicyHint = computed(() =>
  topPControl.value.mode === 'fixed'
    ? t('settings.model.topPFixedByPolicy', {
        value: topPControl.value.value
      })
    : ''
)

const canSelectPermissionMode = computed(() => !isAcpAgent.value)

const providerNameMap = computed(() => {
  const map = new Map<string, string>()
  providerStore.sortedProviders.forEach((provider) => {
    map.set(provider.id, provider.name)
  })
  return map
})
const isModelOptionsReady = computed(() => isAcpAgent.value || modelStore.initialized)
const hasModelOptionsError = computed(
  () => !isAcpAgent.value && !modelStore.initialized && Boolean(modelStore.initializationError)
)
const showModelOptionsLoading = computed(
  () => !isAcpAgent.value && !modelStore.initialized && !hasModelOptionsError.value
)

const modelGroups = computed<GroupedModelList[]>(() => {
  if (!isModelOptionsReady.value) {
    return []
  }

  return modelStore.chatSelectableModelGroups
})

const filteredModelGroups = computed<GroupedModelList[]>(() => {
  const keyword = modelSearchKeyword.value.trim().toLowerCase()
  if (!keyword) {
    return modelGroups.value
  }

  return modelGroups.value
    .map((group) => {
      const providerMatched = `${group.providerName} ${group.providerId}`
        .toLowerCase()
        .includes(keyword)
      return {
        ...group,
        models: providerMatched
          ? group.models
          : group.models.filter((model) =>
              `${model.name} ${model.id}`.toLowerCase().includes(keyword)
            )
      }
    })
    .filter((group) => group.models.length > 0)
})

const generationSettingsModel = computed<ModelSelection | null>(() => {
  return effectiveModelSelection.value
})

const mediaSettings = computed(() => {
  const target = generationSettingsModel.value
  return target && isSameModelSelection(target, modelCapabilities.queryIdentity.value)
    ? modelCapabilities.snapshot.value?.mediaSettings
    : undefined
})
const showOpenAIImageGenerationSettings = computed(() => mediaSettings.value?.image === true)
const showOpenAIVideoGenerationSettings = computed(() => mediaSettings.value?.video === true)

const showOpenAIMediaGenerationSettings = computed(
  () => showOpenAIImageGenerationSettings.value || showOpenAIVideoGenerationSettings.value
)

const normalizePermissionMode = (mode?: PermissionMode | null): PermissionMode =>
  mode === 'default' || mode === 'auto_approve' ? mode : 'full_access'

const permissionModeLabel = computed(() => {
  if (permissionMode.value === 'default') {
    return t('chat.permissionMode.default')
  }
  if (permissionMode.value === 'auto_approve') {
    return t('chat.permissionMode.autoApprove')
  }
  return t('chat.permissionMode.fullAccess')
})

const permissionIcon = computed(() =>
  permissionMode.value === 'full_access'
    ? 'lucide:shield-alert'
    : permissionMode.value === 'auto_approve'
      ? 'lucide:shield-check'
      : 'lucide:shield'
)

const permissionOptions = computed(() => [
  {
    value: 'default' as const,
    label: t('chat.permissionMode.default'),
    icon: 'lucide:shield',
    iconClass: 'text-muted-foreground'
  },
  {
    value: 'auto_approve' as const,
    label: t('chat.permissionMode.autoApprove'),
    icon: 'lucide:shield-check',
    iconClass: 'text-[color:var(--text-primary)]'
  },
  {
    value: 'full_access' as const,
    label: t('chat.permissionMode.fullAccess'),
    icon: 'lucide:shield-alert',
    iconClass: 'text-orange-500'
  }
])

const isModelSelection = (value: unknown): value is ModelSelection => {
  if (!value || typeof value !== 'object') return false
  const candidate = value as { providerId?: unknown; modelId?: unknown }
  return typeof candidate.providerId === 'string' && typeof candidate.modelId === 'string'
}

const findEnabledModelMeta = (providerId: string, modelId: string): RENDERER_MODEL_META | null => {
  return modelStore.findChatSelectableModel(providerId, modelId)?.model ?? null
}

const resolveModelName = (providerId?: string | null, modelId?: string | null): string => {
  if (!modelId) {
    return ''
  }
  if (providerId) {
    const hit = findEnabledModelMeta(providerId, modelId)
    if (hit) {
      return hit.name
    }
  }
  const found = modelStore.findModelByIdOrName(modelId)
  if (found) return found.model.name
  return modelId
}

const resolveModelIconId = (providerId?: string | null, modelId?: string | null): string => {
  if (providerId === 'acp' && modelId) {
    return modelId
  }
  const modelIcon = resolveModelIconKey(modelId?.split('/').at(-1))
  if (modelIcon) return modelIcon
  return providerId || ''
}

const {
  acpConfigState,
  acpInlineOpenOptionId,
  acpConfigReadOnly,
  acpInlineOptions,
  acpOverflowOptions,
  acpAgentLabel,
  acpAgentIconId,
  isAcpConfigLoading,
  getAcpOptionDisplayValue,
  isAcpOptionSaving,
  syncAcpConfigOptions,
  handleAcpConfigOptionsReady,
  onAcpInlineOptionOpenChange,
  onAcpSelectOption,
  onAcpBooleanOption
} = useChatStatusBarAcpConfig({
  t,
  isAcpAgent,
  activeAcpAgentId,
  activeAcpSessionId,
  acpWorkspacePath,
  selectedAgentId: computed(() => agentStore.selectedAgentId),
  selectedAgentName: computed(() => agentStore.selectedAgent?.name ?? null),
  providerClient,
  sessionClient,
  resolveModelName,
  resolveModelIconId
})

const isAcpOptionDisabled = (option: AcpConfigOption, value: string): boolean =>
  acpConfigReadOnly.value || isAcpOptionSaving(option.id) || String(option.currentValue) === value

const getAcpOptionIcon = (option: AcpConfigOption): string => {
  if (isAcpModelOption(option)) return 'lucide:cpu'
  if (option.category === 'mode' || option.id === 'mode') return 'lucide:workflow'
  if (option.category === 'permission' || option.id.includes('permission')) return 'lucide:shield'
  return 'lucide:settings-2'
}

const clearPendingGenerationPersist = () => {
  if (generationPersistTimer) {
    clearTimeout(generationPersistTimer)
    generationPersistTimer = null
  }
  pendingGenerationPatch = {}
}

const invalidateGenerationPersistResponses = () => {
  generationPersistRequestToken += 1
}

const temperatureInputValue = computed(() =>
  temperatureControl.value.mode === 'fixed'
    ? temperatureControl.value.value
    : getNumericInputValue('temperature')
)
const topPInputValue = computed(() =>
  topPControl.value.mode === 'fixed' ? topPControl.value.value : getNumericInputValue('topP')
)
const topPCommittedValue = computed(() => localSettings.value?.topP ?? TOP_P_MAX)
const topPDecreaseDisabled = computed(
  () => localSettings.value?.topP === undefined || topPCommittedValue.value <= TOP_P_MIN
)
const topPIncreaseDisabled = computed(
  () => localSettings.value?.topP !== undefined && topPCommittedValue.value >= TOP_P_MAX
)
const contextLengthInputValue = computed(() => getNumericInputValue('contextLength'))
const maxTokensInputValue = computed(() => getNumericInputValue('maxTokens'))
const timeoutInputValue = computed(() => getNumericInputValue('timeout'))
const thinkingBudgetInputValue = computed(() => getNumericInputValue('thinkingBudget'))
const thinkingBudgetMin = computed(() => Math.max(0, modelCapabilities.budgetRange.value?.min ?? 0))
const thinkingBudgetMax = computed(() => modelCapabilities.budgetRange.value?.max ?? Infinity)
const isThinkingBudgetEnabled = computed(
  () =>
    localSettings.value?.thinkingBudget !== undefined &&
    (!capabilityReasoningPortrait.value?.budgetExclusiveWithEffort ||
      (hasThinkingBudgetSupport(capabilityReasoningPortrait.value) &&
        localSettings.value.reasoningEffort === undefined))
)
const thinkingBudgetHint = computed(() => {
  if (!isThinkingBudgetEnabled.value) {
    return t('common.disabled')
  }
  return ''
})

const showThinkingBudget = computed(() => {
  if (!localSettings.value) {
    return false
  }
  return (
    capabilitySupportsReasoning.value === true &&
    hasThinkingBudgetSupport(capabilityReasoningPortrait.value)
  )
})

const showTemperatureControl = computed(
  () =>
    (temperatureControl.value.mode === 'editable' || temperatureControl.value.mode === 'fixed') &&
    Boolean(localSettings.value)
)
const showTopPControl = computed(
  () =>
    !showOpenAIMediaGenerationSettings.value &&
    (topPControl.value.mode === 'editable' || topPControl.value.mode === 'fixed') &&
    Boolean(localSettings.value)
)

const showVerbosity = computed(
  () =>
    !isAcpAgent.value &&
    supportsVerbosity(capabilityReasoningPortrait.value) &&
    Boolean(localSettings.value)
)

const isAnthropicReasoningEnabled = computed(() => {
  if (!hasAnthropicReasoningToggle(capabilityProviderId.value, capabilityReasoningPortrait.value)) {
    return true
  }
  if (!localSettings.value) {
    return false
  }

  return getReasoningEffectiveEnabledForProvider(
    capabilityProviderId.value,
    capabilityReasoningPortrait.value,
    {
      reasoning: localSettings.value.reasoningEffort !== undefined ? true : undefined,
      reasoningEffort: localSettings.value.reasoningEffort
    }
  )
})

const showReasoningEffort = computed(
  () =>
    !isAcpAgent.value &&
    supportsReasoningEffort(capabilityReasoningPortrait.value) &&
    Boolean(localSettings.value) &&
    (!hasAnthropicReasoningToggle(capabilityProviderId.value, capabilityReasoningPortrait.value) ||
      isAnthropicReasoningEnabled.value)
)
const showReasoningOrchestrationControl = computed(
  () => showReasoningEffort.value || showOrchestrationControl.value
)
const showReasoningVisibility = computed(
  () =>
    !isAcpAgent.value &&
    Boolean(localSettings.value) &&
    (!hasAnthropicReasoningToggle(capabilityProviderId.value, capabilityReasoningPortrait.value) ||
      isAnthropicReasoningEnabled.value) &&
    getReasoningVisibilityOptions(capabilityProviderId.value, capabilityReasoningPortrait.value)
      .length > 0
)

const defaultReasoningEffort = computed(() =>
  normalizeReasoningEffort(
    capabilityReasoningPortrait.value,
    getReasoningEffortDefault(capabilityReasoningPortrait.value)
  )
)
const usesUnsetEffortDefault = computed(
  () =>
    Boolean(capabilityReasoningPortrait.value?.budgetExclusiveWithEffort) ||
    defaultReasoningEffort.value === undefined
)
const effortOptions = computed(() => {
  const options = getReasoningEffortOptions(capabilityReasoningPortrait.value).map((value) => ({
    value,
    label: t(`settings.model.modelConfig.reasoningEffort.options.${value}`)
  }))
  return options.length > 0 && usesUnsetEffortDefault.value
    ? [{ value: '__default', label: t('chat.advancedSettings.useDefault') }, ...options]
    : options
})
const effectiveReasoningEffortValue = computed(
  () =>
    normalizeReasoningEffort(
      capabilityReasoningPortrait.value,
      localSettings.value?.reasoningEffort
    ) ??
    (capabilityReasoningPortrait.value?.budgetExclusiveWithEffort
      ? isThinkingBudgetEnabled.value
        ? '__budget'
        : '__default'
      : (defaultReasoningEffort.value ?? '__default'))
)
const reasoningEffortDisplayLabel = computed(() =>
  effectiveReasoningEffortValue.value === '__budget'
    ? t('chat.advancedSettings.thinkingBudget')
    : (effortOptions.value.find((option) => option.value === effectiveReasoningEffortValue.value)
        ?.label ?? t('chat.advancedSettings.useDefault'))
)
const orchestrationControlTitle = computed(() => {
  const effort = reasoningEffortDisplayLabel.value
  return proactiveCollaborationEnabled.value
    ? `${effort} · ${t('chat.orchestration.proactive.title')} ${t('common.enabled')}`
    : effort
})

const verbosityOptions = computed(() => {
  return getVerbosityOptions(capabilityReasoningPortrait.value).map((value) => ({
    value,
    label: t(`settings.model.modelConfig.verbosity.options.${value}`)
  }))
})
const reasoningVisibilityOptions = computed(() =>
  getReasoningVisibilityOptions(capabilityProviderId.value, capabilityReasoningPortrait.value).map(
    (value) => ({
      value,
      label: t(`settings.model.modelConfig.reasoningVisibility.options.${value}`)
    })
  )
)

const systemPromptOptions = computed<SystemPromptOption[]>(() => {
  const presetOptions: SystemPromptOption[] = [
    {
      id: 'empty',
      label: t('promptSetting.emptySystemPromptOption'),
      content: ''
    },
    ...systemPromptList.value.map((prompt) => ({
      id: prompt.id,
      label: prompt.name,
      content: prompt.content
    }))
  ]

  const currentPrompt = localSettings.value?.systemPrompt ?? ''
  if (!currentPrompt) {
    return presetOptions
  }

  const matched = presetOptions.find((option) => option.content === currentPrompt)
  if (matched) {
    return presetOptions
  }

  return [
    {
      id: '__custom__',
      label: t('chat.advancedSettings.currentCustomPrompt'),
      content: currentPrompt,
      disabled: true
    },
    ...presetOptions
  ]
})

const systemPromptMenuOptions = computed(() =>
  systemPromptOptions.value.map((option) => ({
    id: option.id,
    label: option.label,
    disabled: option.disabled
  }))
)

const hasLoadedGenerationSettingsForCurrentSelection = computed(() => {
  const loadedSelection = loadedSettingsSelection.value
  const effectiveSelection = effectiveModelSelection.value

  return Boolean(
    localSettings.value &&
    loadedSelection &&
    effectiveSelection &&
    loadedSelection.providerId === effectiveSelection.providerId &&
    loadedSelection.modelId === effectiveSelection.modelId
  )
})

const selectedSystemPromptId = computed(() => {
  if (!hasLoadedGenerationSettingsForCurrentSelection.value || !localSettings.value) {
    return 'empty'
  }
  const currentPrompt = localSettings.value.systemPrompt
  const matched = systemPromptOptions.value.find((option) => option.content === currentPrompt)
  return matched?.id ?? 'empty'
})

const showSystemPromptSection = computed(
  () => !isAcpAgent.value && hasLoadedGenerationSettingsForCurrentSelection.value
)

const generationSettingsModelText = computed(() => {
  const selection = generationSettingsModel.value
  if (!selection) {
    return ''
  }
  const providerName = providerNameMap.value.get(selection.providerId) ?? selection.providerId
  return `${providerName} / ${selection.modelId}`
})

const isGenerationSettingsReady = computed(() => {
  const target = generationSettingsModel.value
  const effective = effectiveModelSelection.value
  const loadedSelection = loadedSettingsSelection.value
  if (!target || !effective) {
    return false
  }
  return (
    target.providerId === effective.providerId &&
    target.modelId === effective.modelId &&
    loadedSelection?.providerId === effective.providerId &&
    loadedSelection?.modelId === effective.modelId &&
    Boolean(localSettings.value)
  )
})

const displayIconId = computed(() => {
  if (hasActiveSession.value) {
    return resolveModelIconId(
      activeSessionSelection.value?.providerId,
      activeSessionSelection.value?.modelId
    )
  }
  if (isAcpAgent.value) {
    return resolveModelIconId('acp', agentStore.selectedAgentId)
  }
  return resolveModelIconId(
    draftModelSelection.value?.providerId,
    draftModelSelection.value?.modelId
  )
})

const displayModelText = computed(() => {
  if (!isModelOptionsReady.value) {
    return hasModelOptionsError.value ? t('model.error.loadFailed') : t('common.loading')
  }
  if (isAcpAgent.value) {
    return acpAgentLabel.value
  }
  if (hasActiveSession.value) {
    const selection = activeSessionSelection.value
    if (selection?.modelId) {
      return selection.modelId
    }
    return t('common.selectModel')
  }
  const selection = draftModelSelection.value
  if (selection?.modelId) {
    return selection.modelId
  }
  return t('common.selectModel')
})

const ensureCompleteModelOptionsReady = async (): Promise<boolean> => {
  if (isAcpAgent.value || modelStore.initialized) {
    return true
  }

  try {
    await modelStore.initialize()
    return true
  } catch (error) {
    console.warn('[ChatStatusBar] Failed to initialize enabled models:', error)
    return false
  }
}

const syncDraftModelSelection = async () => {
  const token = ++draftModelSyncToken
  if (hasActiveSession.value) return

  const applyDraftSelection = (selection: ModelSelection | null) => {
    draftModelSelection.value = selection
    draftStore.providerId = selection?.providerId
    draftStore.modelId = selection?.modelId
  }

  if (isAcpAgent.value) {
    const agentId = agentStore.selectedAgentId
    applyDraftSelection(
      selectedAgentType.value === 'acp' && agentId ? { providerId: 'acp', modelId: agentId } : null
    )
    return
  }

  if (!modelStore.initialized) {
    applyDraftSelection(null)
    return
  }

  try {
    const deepChatAgentId = selectedDeepChatAgentId.value ?? 'deepchat'
    const [agentConfig, preferredModel, defaultModel] = await Promise.all([
      resolveDeepChatAgentConfig(deepChatAgentId),
      configClient.getSetting('preferredModel'),
      configClient.getSetting('defaultModel')
    ])
    if (token !== draftModelSyncToken) return

    const resolvedModel = resolvePreferredChatModel({
      modelGroups: modelStore.chatSelectableModelGroups,
      selections: [
        draftStore.providerId && draftStore.modelId
          ? { providerId: draftStore.providerId, modelId: draftStore.modelId }
          : null,
        isModelSelection(agentConfig.defaultModelPreset)
          ? (agentConfig.defaultModelPreset as ChatModelSelection)
          : null,
        isModelSelection(preferredModel) ? (preferredModel as ChatModelSelection) : null,
        isModelSelection(defaultModel) ? (defaultModel as ChatModelSelection) : null
      ]
    })
    applyDraftSelection(
      resolvedModel
        ? { providerId: resolvedModel.providerId, modelId: resolvedModel.model.id }
        : null
    )
    return
  } catch (error) {
    console.warn('[ChatStatusBar] Failed to resolve draft model:', error)
  }

  if (token !== draftModelSyncToken) return
  applyDraftSelection(null)
}

const resolveDefaultGenerationSettings = async (
  providerId: string,
  modelId: string,
  agentId: string = 'deepchat',
  capabilities: RendererModelCapabilities | null = null
): Promise<{ settings: SessionGenerationSettings; rawMaxTokens: number }> => {
  const [agentConfig, modelConfig] = await Promise.all([
    resolveDeepChatAgentConfig(agentId),
    modelClient.getModelConfig(modelId, providerId)
  ])
  const resolvedCapabilityProviderId = capabilities?.identity.providerId ?? providerId
  const temperaturePolicy = capabilities?.requestPolicy.temperature
  const topPPolicy = capabilities?.requestPolicy.topP
  const portrait = capabilities?.reasoningPortrait ?? null
  const modelContextLength = toValidNonNegativeInteger(modelConfig.contextLength)
  const rawMaxTokens =
    modelConfig.derivedMaxTokens === true
      ? DEFAULT_MODEL_MAX_TOKENS
      : toValidNonNegativeInteger(modelConfig.maxTokens)
  const { contextLength, maxTokens } = resolveModelTokenLimits(modelContextLength, rawMaxTokens)
  const timeoutDefault = toValidNonNegativeInteger(modelConfig.timeout) ?? DEFAULT_MODEL_TIMEOUT

  const defaults: SessionGenerationSettings = {
    systemPrompt: agentConfig.systemPrompt ?? '',
    temperature:
      (temperaturePolicy?.mode === 'fixed' ? temperaturePolicy.value : undefined) ??
      parseFiniteNumericValue(modelConfig.temperature) ??
      0.7,
    topP: topPPolicy?.mode === 'fixed' ? topPPolicy.value : normalizeTopP(modelConfig.topP),
    contextLength,
    timeout:
      timeoutDefault >= TIMEOUT_MIN && timeoutDefault <= TIMEOUT_MAX
        ? timeoutDefault
        : DEFAULT_MODEL_TIMEOUT,
    maxTokens: Math.max(
      1,
      Math.min(maxTokens, AGENT_REQUEST_MAX_OUTPUT_TOKENS_CAP, Math.floor(contextLength / 2))
    )
  }

  const imageGeneration = normalizeImageGenerationOptions(modelConfig.imageGeneration)
  if (imageGeneration) {
    defaults.imageGeneration = imageGeneration
  }

  const videoGeneration = normalizeVideoGenerationOptions(modelConfig.videoGeneration)
  if (videoGeneration) {
    defaults.videoGeneration = videoGeneration
  }

  if (portrait?.supported === true && hasThinkingBudgetSupport(portrait)) {
    const defaultBudget = normalizeLegacyThinkingBudgetValue(
      modelConfig.thinkingBudget ??
        (portrait.budgetExclusiveWithEffort ? undefined : portrait.budget?.default)
    )
    if (defaultBudget !== undefined) {
      defaults.thinkingBudget = defaultBudget
    }
  }

  const anthropicReasoningToggle = hasAnthropicReasoningToggle(
    resolvedCapabilityProviderId,
    portrait
  )
  const anthropicReasoningEnabled = anthropicReasoningToggle
    ? getReasoningEffectiveEnabledForProvider(resolvedCapabilityProviderId, portrait, {
        reasoning: modelConfig.reasoning,
        reasoningEffort: modelConfig.reasoningEffort
      })
    : true

  if (supportsReasoningEffort(portrait) && anthropicReasoningEnabled) {
    const effort = normalizeReasoningEffort(
      portrait,
      modelConfig.reasoningEffort ??
        (portrait?.budgetExclusiveWithEffort ? undefined : getReasoningEffortDefault(portrait))
    )
    if (effort) {
      defaults.reasoningEffort = effort
      if (portrait?.budgetExclusiveWithEffort) delete defaults.thinkingBudget
    }
  }

  const reasoningVisibility = normalizeReasoningVisibility(
    resolvedCapabilityProviderId,
    portrait,
    modelConfig.reasoningVisibility ?? portrait?.visibility
  )
  if (anthropicReasoningEnabled && reasoningVisibility) {
    defaults.reasoningVisibility = reasoningVisibility
  }

  if (supportsVerbosity(portrait)) {
    const verbosity = normalizeVerbosity(portrait, modelConfig.verbosity ?? portrait?.verbosity)
    if (verbosity) {
      defaults.verbosity = verbosity
    }
  }

  return { settings: defaults, rawMaxTokens: rawMaxTokens ?? maxTokens }
}

const flushGenerationPatch = async () => {
  const patch = pendingGenerationPatch
  pendingGenerationPatch = {}
  generationPersistTimer = null

  if (Object.keys(patch).length === 0) {
    return
  }

  const sessionId = sessionStore.activeSessionId
  if (!sessionId) {
    draftStore.updateGenerationSettings(patch)
    return
  }

  const requestToken = ++generationPersistRequestToken
  const localRevisionAtRequest = generationLocalRevision
  activeGenerationPersistRequests += 1
  try {
    const updated = await sessionClient.updateSessionGenerationSettings(sessionId, patch)
    if (
      ('contextLength' in patch || 'maxTokens' in patch) &&
      sessionStore.activeSessionId === sessionId
    ) {
      sessionStore.synchronizeContextOccupancy(sessionId)
    }
    if (requestToken !== generationPersistRequestToken) {
      return
    }
    if (localRevisionAtRequest !== generationLocalRevision) {
      return
    }
    localSettings.value = { ...updated }
    persistedMaxTokens.value = updated.persistedMaxTokens ?? null
    if (!hasNumericInputEdits()) {
      resetNumericInputState()
    }
  } catch (error) {
    console.warn('[ChatStatusBar] Failed to update generation settings:', error)
  } finally {
    activeGenerationPersistRequests = Math.max(0, activeGenerationPersistRequests - 1)
    refreshStaleGenerationSettings()
  }
}

const scheduleGenerationPersist = (patch: Partial<SessionGenerationSettings>) => {
  if (!sessionStore.activeSessionId) {
    clearPendingGenerationPersist()
    draftStore.updateGenerationSettings(patch)
    return
  }

  pendingGenerationPatch = { ...pendingGenerationPatch, ...patch }
  if (generationPersistTimer) {
    clearTimeout(generationPersistTimer)
  }
  generationPersistTimer = setTimeout(() => {
    void flushGenerationPatch()
  }, 300)
}

const updateLocalGenerationSettings = (patch: Partial<SessionGenerationSettings>) => {
  if (!localSettings.value) {
    return
  }
  generationSyncToken += 1
  generationLocalRevision += 1

  const nextPatch = { ...patch }
  if (capabilityReasoningPortrait.value?.budgetExclusiveWithEffort) {
    if (nextPatch.reasoningEffort !== undefined) {
      nextPatch.thinkingBudget = undefined
    } else if (nextPatch.thinkingBudget !== undefined) {
      nextPatch.reasoningEffort = undefined
    }
  }
  if (isTemperatureFixed.value) {
    delete nextPatch.temperature
  }
  if (isTopPFixed.value) {
    delete nextPatch.topP
  }

  const next: SessionGenerationSettings = {
    ...localSettings.value,
    ...nextPatch
  }

  localSettings.value = next

  const normalizedPatch: Partial<SessionGenerationSettings> = {}
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'systemPrompt')) {
    normalizedPatch.systemPrompt = next.systemPrompt
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'temperature')) {
    normalizedPatch.temperature = next.temperature
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'topP')) {
    normalizedPatch.topP = normalizeTopP(next.topP)
    next.topP = normalizedPatch.topP
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'contextLength')) {
    normalizedPatch.contextLength = next.contextLength
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'maxTokens')) {
    normalizedPatch.maxTokens = next.maxTokens
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'timeout')) {
    normalizedPatch.timeout = next.timeout
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'thinkingBudget')) {
    normalizedPatch.thinkingBudget = next.thinkingBudget
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'reasoningEffort')) {
    normalizedPatch.reasoningEffort = next.reasoningEffort
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'reasoningVisibility')) {
    normalizedPatch.reasoningVisibility = next.reasoningVisibility
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'verbosity')) {
    normalizedPatch.verbosity = next.verbosity
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'imageGeneration')) {
    normalizedPatch.imageGeneration = normalizeImageGenerationOptions(next.imageGeneration)
    next.imageGeneration = normalizedPatch.imageGeneration
  }
  if (Object.prototype.hasOwnProperty.call(nextPatch, 'videoGeneration')) {
    normalizedPatch.videoGeneration = normalizeVideoGenerationOptions(next.videoGeneration)
    next.videoGeneration = normalizedPatch.videoGeneration
  }

  scheduleGenerationPersist(normalizedPatch)
}

const deriveMaxTokensForContext = (
  contextLength: number,
  rawMaxTokens: number | null = modelRawMaxTokens.value
): number | undefined => {
  if (
    rawMaxTokens === null ||
    !Number.isFinite(rawMaxTokens) ||
    !Number.isFinite(contextLength) ||
    contextLength <= 0
  ) {
    return undefined
  }
  return Math.max(
    1,
    Math.min(rawMaxTokens, AGENT_REQUEST_MAX_OUTPUT_TOKENS_CAP, Math.floor(contextLength / 2))
  )
}

const runSyncGenerationSettings = async () => {
  if (isChatStatusBarUnmounted) return
  const token = ++generationSyncToken
  const skipDraftReasoningClears = skipNextDraftReasoningClears
  skipNextDraftReasoningClears = false
  clearPendingGenerationPersist()
  invalidateGenerationPersistResponses()
  resetNumericInputState()
  loadedSettingsSelection.value = null

  if (isAcpAgent.value) {
    localSettings.value = null
    modelRawMaxTokens.value = null
    persistedMaxTokens.value = null
    loadedSettingsSelection.value = null
    modelCapabilities.clear()
    return
  }

  const selection = effectiveModelSelection.value
  if (!selection) {
    localSettings.value = null
    modelRawMaxTokens.value = null
    persistedMaxTokens.value = null
    loadedSettingsSelection.value = null
    modelCapabilities.clear()
    return
  }

  const capabilities = await modelCapabilities.load(selection)
  if (token !== generationSyncToken) {
    return
  }

  const sessionId = sessionStore.activeSessionId
  const defaultAgentId = sessionId
    ? (sessionStore.activeSession?.agentId ?? 'deepchat')
    : (selectedDeepChatAgentId.value ?? 'deepchat')
  const defaultSettingsPromise = resolveDefaultGenerationSettings(
    selection.providerId,
    selection.modelId,
    defaultAgentId,
    capabilities
  ).catch((error) => {
    console.warn('[ChatStatusBar] Failed to resolve default generation settings:', error)
    return null
  })

  if (sessionId) {
    try {
      const settings = await sessionClient.getSessionGenerationSettings(sessionId)
      if (token !== generationSyncToken) {
        return
      }
      const defaultSettings = await defaultSettingsPromise
      if (token !== generationSyncToken) {
        return
      }
      const defaults = defaultSettings?.settings ?? null
      modelRawMaxTokens.value = defaultSettings?.rawMaxTokens ?? null
      if (settings) {
        localSettings.value = { ...settings }
        persistedMaxTokens.value = settings.persistedMaxTokens ?? null
        loadedSettingsSelection.value = { ...selection }
      } else if (defaults) {
        localSettings.value = defaults
        persistedMaxTokens.value = null
        loadedSettingsSelection.value = { ...selection }
      }
      return
    } catch (error) {
      console.warn('[ChatStatusBar] Failed to load session generation settings:', error)
    }
  }

  const defaultSettings = await defaultSettingsPromise
  if (token !== generationSyncToken || !defaultSettings) {
    return
  }
  const defaults = defaultSettings.settings
  modelRawMaxTokens.value = defaultSettings.rawMaxTokens
  const draftOverrides = draftStore.toGenerationSettings()
  const draftMaxTokens = draftStore.maxTokens
  const draftPortrait = capabilities?.reasoningPortrait
  const hasDraftThinkingBudget =
    Boolean(draftOverrides) &&
    Object.prototype.hasOwnProperty.call(draftOverrides, 'thinkingBudget')
  const hasDraftReasoningEffort =
    Boolean(draftOverrides) &&
    Object.prototype.hasOwnProperty.call(draftOverrides, 'reasoningEffort')
  if (draftOverrides) {
    const ordinaryDraftOverrides = { ...draftOverrides }
    delete ordinaryDraftOverrides.contextLength
    delete ordinaryDraftOverrides.maxTokens
    delete ordinaryDraftOverrides.thinkingBudget
    delete ordinaryDraftOverrides.reasoningEffort
    Object.assign(defaults, ordinaryDraftOverrides)
    if (Object.prototype.hasOwnProperty.call(draftOverrides, 'contextLength')) {
      defaults.contextLength = draftOverrides.contextLength ?? defaults.contextLength
    }
    if (Object.prototype.hasOwnProperty.call(draftOverrides, 'maxTokens')) {
      defaults.maxTokens = draftOverrides.maxTokens ?? defaults.maxTokens
    }
    if (draftPortrait?.budgetExclusiveWithEffort) {
      if (hasDraftThinkingBudget) {
        defaults.thinkingBudget = draftOverrides.thinkingBudget
        if (draftOverrides.thinkingBudget !== undefined) defaults.reasoningEffort = undefined
      }
      if (hasDraftReasoningEffort) {
        defaults.reasoningEffort =
          draftOverrides.reasoningEffort === undefined
            ? undefined
            : normalizeReasoningEffort(draftPortrait, draftOverrides.reasoningEffort)
        if (defaults.reasoningEffort !== undefined) {
          defaults.thinkingBudget = undefined
        }
      }
    } else {
      if (
        hasDraftThinkingBudget &&
        (draftOverrides.thinkingBudget !== undefined || !skipDraftReasoningClears)
      ) {
        defaults.thinkingBudget = draftOverrides.thinkingBudget
      }
      if (
        hasDraftReasoningEffort &&
        (draftOverrides.reasoningEffort !== undefined || !skipDraftReasoningClears)
      ) {
        defaults.reasoningEffort =
          draftOverrides.reasoningEffort === undefined
            ? undefined
            : normalizeReasoningEffort(draftPortrait, draftOverrides.reasoningEffort)
      }
    }
  }
  if (draftMaxTokens === undefined) {
    defaults.maxTokens =
      deriveMaxTokensForContext(defaults.contextLength, defaultSettings.rawMaxTokens) ??
      defaults.maxTokens
  }
  persistedMaxTokens.value = draftMaxTokens ?? null
  localSettings.value = defaults
  loadedSettingsSelection.value = { ...selection }
}

const syncGenerationSettings = () => {
  if (generationSyncQueued) {
    return
  }

  generationSyncQueued = true
  void nextTick(() => {
    generationSyncQueued = false
    void runSyncGenerationSettings().catch((error) => {
      console.warn('[ChatStatusBar] Failed to sync generation settings:', error)
    })
  })
}
const reloadSystemPrompts = async () => {
  try {
    systemPromptList.value = await configClient.getSystemPrompts()
  } catch (error) {
    console.warn('[ChatStatusBar] Failed to load system prompt options:', error)
    systemPromptList.value = []
  }
}

async function resolveOrchestrationCapability(
  target: OrchestrationCapabilityTarget,
  targetKey: string
): Promise<OrchestrationCapability | null> {
  const token = ++orchestrationCapabilityRequestToken
  orchestrationCapability.value = null
  orchestrationCapabilityLoadFailed.value = false
  isOrchestrationCapabilityLoading.value = true

  try {
    const capability = await orchestrationClient.getCapability(target)
    if (
      token !== orchestrationCapabilityRequestToken ||
      orchestrationCapabilityTargetKey.value !== targetKey
    ) {
      return null
    }
    orchestrationCapability.value = capability
    return capability
  } catch (error) {
    if (
      token !== orchestrationCapabilityRequestToken ||
      orchestrationCapabilityTargetKey.value !== targetKey
    ) {
      return null
    }
    orchestrationCapabilityLoadFailed.value = true
    console.warn('[ChatStatusBar] Failed to load orchestration capability:', error)
    return null
  } finally {
    if (token === orchestrationCapabilityRequestToken) {
      isOrchestrationCapabilityLoading.value = false
    }
  }
}

async function refreshOrchestrationCapability(): Promise<OrchestrationCapability | null> {
  const target = orchestrationCapabilityTarget.value
  const targetKey = orchestrationCapabilityTargetKey.value
  if (!target || !targetKey) {
    orchestrationCapabilityRequestToken += 1
    orchestrationCapability.value = null
    orchestrationCapabilityLoadFailed.value = false
    isOrchestrationCapabilityLoading.value = false
    return null
  }
  return await resolveOrchestrationCapability(target, targetKey)
}

watch(
  orchestrationCapabilityTargetKey,
  (targetKey, previousTargetKey) => {
    if (previousTargetKey !== undefined && targetKey !== previousTargetKey) {
      orchestrationPolicyRequestToken += 1
      isOrchestrationPolicySaving.value = false
    }
    void refreshOrchestrationCapability()
  },
  { immediate: true }
)

watch(isOrchestrationPanelOpen, (open) => {
  if (open) {
    void refreshOrchestrationCapability()
  }
})

watch(
  [
    hasActiveSession,
    isAcpAgent,
    () => agentStore.selectedAgentId,
    () => modelStore.initialized,
    () => modelStore.chatSelectableModelGroupsRevision
  ],
  () => {
    if (hasActiveSession.value) return
    void syncDraftModelSelection()
  },
  { immediate: true }
)

watch(
  [() => sessionStore.activeSessionId, canSelectPermissionMode, () => draftStore.permissionMode],
  async ([sessionId, canSelect, draftPermissionMode]) => {
    const token = ++permissionSyncToken
    if (!canSelect) {
      permissionMode.value = 'full_access'
      return
    }

    if (!sessionId) {
      permissionMode.value = normalizePermissionMode(draftPermissionMode)
      return
    }

    try {
      const mode = await sessionClient.getPermissionMode(sessionId)
      if (token !== permissionSyncToken) return
      permissionMode.value = normalizePermissionMode(mode)
    } catch (error) {
      console.warn('[ChatStatusBar] Failed to load permission mode:', error)
      if (token !== permissionSyncToken) return
      permissionMode.value = 'full_access'
    }
  },
  { immediate: true }
)

watch(
  [
    () => sessionStore.activeSessionId,
    () => sessionStore.activeSession?.providerId,
    () => sessionStore.activeSession?.modelId,
    () => draftModelSelection.value?.providerId,
    () => draftModelSelection.value?.modelId,
    () => isAcpAgent.value
  ],
  () => {
    syncGenerationSettings()
  },
  { immediate: true }
)

watch(
  [
    () => sessionStore.activeSessionId,
    () => sessionStore.activeSession?.providerId,
    () => sessionStore.activeSession?.modelId,
    () => sessionStore.activeSession?.projectDir,
    () => agentStore.selectedAgentId,
    () => projectStore.selectedProject?.path,
    () => projectStore.defaultChatWorkspacePath,
    () => props.acpDraftSessionId,
    () => isAcpAgent.value
  ],
  () => {
    cancelAcpConfigSyncTask?.()
    cancelAcpConfigSyncTask = scheduleStartupDeferredTask(async () => {
      await syncAcpConfigOptions()
    })
  },
  { immediate: true }
)

function getEffectiveModelSelectionSnapshot(): ModelSelection | null {
  return effectiveModelSelection.value ? { ...effectiveModelSelection.value } : null
}

watch(isModelPanelOpen, (open) => {
  if (open) {
    modelSearchKeyword.value = ''

    if (isAcpAgent.value) {
      return
    }

    void (async () => {
      const ready = await ensureCompleteModelOptionsReady()
      if (!ready || !isModelPanelOpen.value) {
        return
      }
      await nextTick()
      const input = document.querySelector<HTMLInputElement>('[data-model-search-input="true"]')
      input?.focus()
    })()
    return
  }

  modelSearchKeyword.value = ''
})

onBeforeUnmount(() => {
  isChatStatusBarUnmounted = true
  generationSyncToken += 1
  orchestrationCapabilityRequestToken += 1
  orchestrationPolicyRequestToken += 1
  clearPendingGenerationPersist()
  invalidateGenerationPersistResponses()
  cancelAcpConfigSyncTask?.()
  cancelAcpConfigSyncTask = null
  unsubscribeAcpConfigOptionsReady?.()
  unsubscribeAcpConfigOptionsReady = null
  unsubscribeModelConfigChange?.()
  unsubscribeModelConfigChange = null
  unsubscribeModelsChanged?.()
  unsubscribeModelsChanged = null
})

onMounted(() => {
  unsubscribeAcpConfigOptionsReady = sessionClient.onAcpConfigOptionsReady(
    handleAcpConfigOptionsReady
  )
})

function isModelSelected(providerId: string, modelId: string) {
  return (
    effectiveModelSelection.value?.providerId === providerId &&
    effectiveModelSelection.value?.modelId === modelId
  )
}

async function completeSwitchModelOnboardingIfNeeded(previousSelection: ModelSelection | null) {
  const currentSelection = getEffectiveModelSelectionSnapshot()
  const alreadySelected =
    previousSelection?.providerId === currentSelection?.providerId &&
    previousSelection?.modelId === currentSelection?.modelId

  if (alreadySelected) {
    return
  }

  try {
    const state = await onboardingClient.getState()
    if (state.status !== 'active' || state.currentStepId !== 'switch-model') {
      return
    }

    const nextState = await onboardingClient.setStepStatus({
      stepId: 'switch-model',
      status: 'completed'
    })

    if (nextState.currentStepId === null) {
      await onboardingClient.complete()
    }

    requestGuidedOnboardingResume('step-completed')
  } catch (error) {
    console.warn('[ChatStatusBar] Failed to complete switch-model onboarding step:', error)
  }
}

async function changeModelSelection(
  providerId: string,
  modelId: string
): Promise<{
  applied: boolean
  selectionChanged: boolean
  previousSelection: ModelSelection | null
}> {
  const ready = await ensureCompleteModelOptionsReady()
  const previousSelection = getEffectiveModelSelectionSnapshot()

  if (!ready) {
    return { applied: false, selectionChanged: false, previousSelection }
  }

  if (isModelSelectionLocked.value) {
    return { applied: false, selectionChanged: false, previousSelection }
  }

  if (
    effectiveModelSelection.value?.providerId === providerId &&
    effectiveModelSelection.value?.modelId === modelId
  ) {
    return { applied: true, selectionChanged: false, previousSelection }
  }

  if (hasActiveSession.value) {
    const sessionId = sessionStore.activeSessionId
    if (!sessionId) {
      return { applied: false, selectionChanged: false, previousSelection }
    }
    try {
      await chatSessionStore.setSessionModel(sessionId, providerId, modelId)
      return { applied: true, selectionChanged: true, previousSelection }
    } catch (error) {
      console.warn('[ChatStatusBar] Failed to switch active session model:', error)
      return { applied: false, selectionChanged: false, previousSelection }
    }
  }

  const previousDraftSelection = draftModelSelection.value ? { ...draftModelSelection.value } : null
  const previousDraftProviderId = draftStore.providerId
  const previousDraftModelId = draftStore.modelId
  const previousDraftGenerationSettings = draftStore.toGenerationSettings() ?? {}
  const clearedDraftModelOverrides = {
    temperature: undefined,
    topP: undefined,
    contextLength: undefined,
    maxTokens: undefined,
    timeout: undefined,
    thinkingBudget: undefined,
    reasoningEffort: undefined,
    reasoningVisibility: undefined,
    verbosity: undefined,
    imageGeneration: undefined,
    videoGeneration: undefined
  } as Partial<SessionGenerationSettings>

  try {
    clearPendingGenerationPersist()
    skipNextDraftReasoningClears = true
    draftStore.updateGenerationSettings(clearedDraftModelOverrides)
    draftModelSelection.value = { providerId, modelId }
    draftStore.providerId = providerId
    draftStore.modelId = modelId
    await configClient.setSetting('preferredModel', { providerId, modelId })
    return { applied: true, selectionChanged: true, previousSelection }
  } catch (error) {
    skipNextDraftReasoningClears = false
    draftModelSelection.value = previousDraftSelection
    draftStore.providerId = previousDraftProviderId
    draftStore.modelId = previousDraftModelId
    draftStore.updateGenerationSettings(previousDraftGenerationSettings)
    console.warn('[ChatStatusBar] Failed to switch draft model:', error)
    return { applied: false, selectionChanged: false, previousSelection }
  }
}

async function handleModelQuickSelect(providerId: string, modelId: string) {
  const result = await changeModelSelection(providerId, modelId)
  if (!result.applied) {
    return
  }

  if (result.selectionChanged) {
    await completeSwitchModelOnboardingIfNeeded(result.previousSelection)
  }

  isModelPanelOpen.value = false
}

function openModelPicker(): boolean {
  if (!showModelPopover.value) {
    return false
  }
  isModelPanelOpen.value = true
  return true
}

async function retryModelOptionsInitialization() {
  await ensureCompleteModelOptionsReady()
}

function hasBlockingGenerationSettingsEdit(): boolean {
  return (
    activeNumericInput.value !== null ||
    generationPersistTimer !== null ||
    activeGenerationPersistRequests > 0 ||
    Object.keys(pendingGenerationPatch).length > 0 ||
    Object.values(numericInputErrors.value).some(Boolean)
  )
}

function refreshStaleGenerationSettings() {
  if (
    isChatStatusBarUnmounted ||
    !modelConfigStale.value ||
    isAcpAgent.value ||
    !localSettings.value ||
    !(isSessionSettingsPanelOpen.value || isGenerationSettingsExpanded.value) ||
    hasBlockingGenerationSettingsEdit()
  ) {
    return
  }
  modelConfigStale.value = false
  syncGenerationSettings()
}

function handleSessionPanelOpenChange(open: boolean) {
  isSessionSettingsPanelOpen.value = open
  if (!open) {
    return
  }
  if (showSystemPromptSection.value) {
    void reloadSystemPrompts()
  }
  refreshStaleGenerationSettings()
}

watch(activeNumericInput, (field) => {
  if (field === null) {
    refreshStaleGenerationSettings()
  }
})

watch(isGenerationSettingsExpanded, (open) => {
  if (open) {
    refreshStaleGenerationSettings()
  }
})

unsubscribeModelConfigChange =
  modelClient.onModelConfigChanged?.((payload) => {
    const selection = effectiveModelSelection.value
    if (!selection) {
      return
    }
    if (payload.changeType !== 'imported') {
      if (!payload.providerId || !payload.modelId) {
        return
      }
      if (
        payload.providerId.toLowerCase() !== selection.providerId.toLowerCase() ||
        payload.modelId.toLowerCase() !== selection.modelId.toLowerCase()
      ) {
        return
      }
    }
    modelConfigStale.value = true
    refreshStaleGenerationSettings()
  }) ?? null

unsubscribeModelsChanged =
  modelClient.onModelsChanged?.((payload) => {
    const selection = effectiveModelSelection.value
    if (!selection) {
      return
    }
    if (
      payload.providerId &&
      payload.providerId.toLowerCase() !== selection.providerId.toLowerCase()
    ) {
      return
    }
    modelConfigStale.value = true
    refreshStaleGenerationSettings()
  }) ?? null

function onSystemPromptSelect(optionId: string) {
  if (!hasLoadedGenerationSettingsForCurrentSelection.value || !localSettings.value) {
    return
  }
  const option = systemPromptOptions.value.find((item) => item.id === optionId)
  if (!option || option.disabled) {
    return
  }
  updateLocalGenerationSettings({ systemPrompt: option.content })
}

const isContextOutputAuto = computed(
  () => localSettings.value !== null && persistedMaxTokens.value === null
)

const commitNumericField = (
  field: GenerationNumericField,
  rawValue: string | number
): number | undefined => {
  if (!localSettings.value) {
    stopNumericInputEdit(field)
    resetNumericInputFieldState(field)
    return undefined
  }

  const error = validateGenerationNumericField(field, rawValue, {
    contextLength: localSettings.value.contextLength,
    maxTokens:
      usesChatGPTPlan.value || (field === 'contextLength' && isContextOutputAuto.value)
        ? undefined
        : (persistedMaxTokens.value ?? localSettings.value.maxTokens),
    thinkingBudgetRange: modelCapabilities.budgetRange.value ?? undefined
  })
  if (error) {
    stopNumericInputEdit(field)
    setNumericInputError(field, error)
    return undefined
  }

  const numeric = parseFiniteNumericValue(rawValue)
  if (numeric === undefined) {
    stopNumericInputEdit(field)
    setNumericInputError(field, field === 'temperature' ? 'finite_number' : 'non_negative_integer')
    return undefined
  }

  stopNumericInputEdit(field)
  clearNumericInputError(field)
  return numeric
}

const roundTemperatureStepValue = (value: number): number => Number(value.toFixed(10))

function stepTemperature(direction: -1 | 1) {
  if (!localSettings.value) {
    return
  }
  if (isTemperatureFixed.value) {
    return
  }
  if (hasNumericInputError('temperature')) {
    return
  }
  const next = roundTemperatureStepValue(
    localSettings.value.temperature + direction * TEMPERATURE_STEP
  )
  updateLocalGenerationSettings({ temperature: next })
  resetNumericInputFieldState('temperature')
}

const roundTopPStepValue = (value: number): number => Number(value.toFixed(10))

function normalizeTopP(value: unknown): number | undefined {
  const numeric = parseFiniteNumericValue(value)
  return numeric !== undefined && numeric >= 0.1 && numeric <= 1 ? numeric : undefined
}

function stepTopP(direction: -1 | 1) {
  if (!localSettings.value) {
    return
  }
  if (isTopPFixed.value) {
    return
  }
  if (hasNumericInputError('topP')) {
    return
  }
  if (direction === -1 && localSettings.value.topP === undefined) {
    return
  }
  const current = localSettings.value.topP ?? TOP_P_MAX
  const next = Math.min(TOP_P_MAX, Math.max(TOP_P_MIN, current + direction * TOP_P_STEP))
  updateLocalGenerationSettings({ topP: roundTopPStepValue(next) })
  resetNumericInputFieldState('topP')
}

function onTopPInput(value: string | number) {
  if (isTopPFixed.value) {
    return
  }
  setNumericInputDraft('topP', value)
}

function commitTopPInput() {
  if (isTopPFixed.value) {
    resetNumericInputFieldState('topP')
    return
  }
  if (numericInputDrafts.value.topP.trim() === '') {
    stopNumericInputEdit('topP')
    clearNumericInputError('topP')
    updateLocalGenerationSettings({ topP: undefined })
    resetNumericInputFieldState('topP')
    return
  }

  const draftNum = parseFiniteNumericValue(numericInputDrafts.value.topP)
  if (draftNum !== undefined) {
    if (draftNum < TOP_P_MIN) {
      numericInputDrafts.value.topP = String(TOP_P_MIN)
    } else if (draftNum > TOP_P_MAX) {
      numericInputDrafts.value.topP = String(TOP_P_MAX)
    }
  }

  const next = commitNumericField('topP', numericInputDrafts.value.topP)
  if (next === undefined) {
    return
  }
  updateLocalGenerationSettings({ topP: next })
  resetNumericInputFieldState('topP')
}

function onTemperatureInput(value: string | number) {
  if (isTemperatureFixed.value) {
    return
  }
  setNumericInputDraft('temperature', value)
}

function commitTemperatureInput() {
  if (isTemperatureFixed.value) {
    resetNumericInputFieldState('temperature')
    return
  }
  const next = commitNumericField('temperature', numericInputDrafts.value.temperature)
  if (next === undefined) {
    return
  }
  updateLocalGenerationSettings({ temperature: next })
  resetNumericInputFieldState('temperature')
}

function stepContextLength(direction: -1 | 1) {
  if (!localSettings.value) {
    return
  }
  if (hasNumericInputError('contextLength')) {
    return
  }
  const next = Math.max(0, localSettings.value.contextLength + direction * CONTEXT_LENGTH_STEP)
  const committed = commitNumericField('contextLength', next)
  if (committed === undefined) {
    return
  }
  applyAutoContextOutput(committed)
  updateLocalGenerationSettings(contextLengthPatch(committed))
  resetNumericInputFieldState('contextLength')
}

function contextLengthPatch(contextLength: number): Partial<SessionGenerationSettings> {
  const maxTokens = localSettings.value?.maxTokens
  return usesChatGPTPlan.value && maxTokens !== undefined && maxTokens > contextLength
    ? { contextLength, maxTokens: contextLength }
    : { contextLength }
}

function applyAutoContextOutput(contextLength: number) {
  const settings = localSettings.value
  if (!settings || !isContextOutputAuto.value) {
    return
  }
  const autoTokens = deriveMaxTokensForContext(contextLength)
  if (autoTokens !== undefined) {
    settings.maxTokens = autoTokens
  }
}

function onContextLengthInput(value: string | number) {
  setNumericInputDraft('contextLength', value)
}

function commitContextLengthInput() {
  if (!hasNumericInputChanged('contextLength') && !hasNumericInputError('contextLength')) {
    stopNumericInputEdit('contextLength')
    resetNumericInputFieldState('contextLength')
    return
  }
  const next = commitNumericField('contextLength', numericInputDrafts.value.contextLength)
  if (next === undefined) {
    return
  }
  applyAutoContextOutput(next)
  updateLocalGenerationSettings(contextLengthPatch(next))
  resetNumericInputFieldState('contextLength')
}

function stepMaxTokens(direction: -1 | 1) {
  if (!localSettings.value) {
    return
  }
  if (hasNumericInputError('maxTokens')) {
    return
  }
  const next = Math.max(0, localSettings.value.maxTokens + direction * MAX_TOKENS_STEP)
  const committed = commitNumericField('maxTokens', next)
  if (committed === undefined) {
    return
  }
  persistedMaxTokens.value = committed
  updateLocalGenerationSettings({ maxTokens: committed })
  resetNumericInputFieldState('maxTokens')
}

function onMaxTokensInput(value: string | number) {
  setNumericInputDraft('maxTokens', value)
}

function commitMaxTokensInput() {
  if (!hasNumericInputChanged('maxTokens') && !hasNumericInputError('maxTokens')) {
    stopNumericInputEdit('maxTokens')
    resetNumericInputFieldState('maxTokens')
    return
  }
  const next = commitNumericField('maxTokens', numericInputDrafts.value.maxTokens)
  if (next === undefined) {
    return
  }
  persistedMaxTokens.value = next
  updateLocalGenerationSettings({ maxTokens: next })
  resetNumericInputFieldState('maxTokens')
}

function stepTimeout(direction: -1 | 1) {
  if (!localSettings.value) {
    return
  }
  if (hasNumericInputError('timeout')) {
    return
  }

  const next = Math.max(
    TIMEOUT_MIN,
    Math.min(TIMEOUT_MAX, localSettings.value.timeout + direction * TIMEOUT_STEP)
  )
  const committed = commitNumericField('timeout', next)
  if (committed === undefined) {
    return
  }
  updateLocalGenerationSettings({ timeout: committed })
  resetNumericInputFieldState('timeout')
}

function onTimeoutInput(value: string | number) {
  setNumericInputDraft('timeout', value)
}

function commitTimeoutInput() {
  const next = commitNumericField('timeout', numericInputDrafts.value.timeout)
  if (next === undefined) {
    return
  }
  updateLocalGenerationSettings({ timeout: next })
  resetNumericInputFieldState('timeout')
}

function onThinkingBudgetToggle(enabled: boolean) {
  if (!localSettings.value) {
    return
  }
  if (!enabled) {
    stopNumericInputEdit('thinkingBudget')
    resetNumericInputFieldState('thinkingBudget')
    updateLocalGenerationSettings({ thinkingBudget: undefined })
    return
  }

  const preferred = commitNumericField('thinkingBudget', thinkingBudgetMin.value)
  if (preferred === undefined) return
  updateLocalGenerationSettings({ thinkingBudget: preferred })
  resetNumericInputFieldState('thinkingBudget')
}

function stepThinkingBudget(direction: -1 | 1) {
  if (!localSettings.value) {
    return
  }
  if (hasNumericInputError('thinkingBudget')) {
    return
  }
  const current = localSettings.value.thinkingBudget ?? 0
  const next = Math.min(
    thinkingBudgetMax.value,
    Math.max(thinkingBudgetMin.value, current + direction * THINKING_BUDGET_STEP)
  )
  const committed = commitNumericField('thinkingBudget', next)
  if (committed === undefined) {
    return
  }
  updateLocalGenerationSettings({ thinkingBudget: committed })
  resetNumericInputFieldState('thinkingBudget')
}

function onThinkingBudgetInput(value: string | number) {
  setNumericInputDraft('thinkingBudget', value)
}

function commitThinkingBudgetInput() {
  const next = commitNumericField('thinkingBudget', numericInputDrafts.value.thinkingBudget)
  if (next === undefined) {
    return
  }
  updateLocalGenerationSettings({ thinkingBudget: next })
  resetNumericInputFieldState('thinkingBudget')
}

function onReasoningEffortSelect(value: string) {
  if (!localSettings.value) {
    return
  }

  if (value === '__default') {
    updateLocalGenerationSettings(
      capabilityReasoningPortrait.value?.budgetExclusiveWithEffort
        ? { reasoningEffort: undefined, thinkingBudget: undefined }
        : { reasoningEffort: undefined }
    )
    return
  }
  const normalized = normalizeReasoningEffort(capabilityReasoningPortrait.value, value)
  if (!normalized) {
    return
  }
  updateLocalGenerationSettings({ reasoningEffort: normalized })
}

function onVerbositySelect(value: string) {
  if (!localSettings.value) {
    return
  }
  const normalized = normalizeVerbosity(capabilityReasoningPortrait.value, value)
  if (!normalized) {
    return
  }
  updateLocalGenerationSettings({ verbosity: normalized })
}

function onReasoningVisibilitySelect(value: string) {
  if (!localSettings.value) {
    return
  }
  const normalized = normalizeReasoningVisibility(
    capabilityProviderId.value,
    capabilityReasoningPortrait.value,
    value
  )
  if (!normalized) {
    return
  }
  updateLocalGenerationSettings({ reasoningVisibility: normalized })
}

function onImageGenerationSettingsUpdate(
  imageGeneration: SessionGenerationSettings['imageGeneration']
) {
  if (!localSettings.value) {
    return
  }
  updateLocalGenerationSettings({
    imageGeneration: normalizeImageGenerationOptions(imageGeneration)
  })
}

function onVideoGenerationSettingsUpdate(
  videoGeneration: SessionGenerationSettings['videoGeneration']
) {
  if (!localSettings.value) {
    return
  }
  updateLocalGenerationSettings({
    videoGeneration: normalizeVideoGenerationOptions(videoGeneration)
  })
}

async function onProactiveCollaborationToggle(enabled: boolean): Promise<boolean> {
  if (enabled === proactiveCollaborationEnabled.value) {
    return true
  }
  if (isOrchestrationPolicySaving.value) {
    return false
  }

  const target = orchestrationCapabilityTarget.value
  const targetKey = orchestrationCapabilityTargetKey.value
  if (!target || !targetKey) {
    return false
  }

  const policy = enabled ? 'proactive' : 'explicit'
  const token = ++orchestrationPolicyRequestToken
  isOrchestrationPolicySaving.value = true

  try {
    if (enabled) {
      const capability = await resolveOrchestrationCapability(target, targetKey)
      if (
        token !== orchestrationPolicyRequestToken ||
        orchestrationCapabilityTargetKey.value !== targetKey ||
        capability?.available !== true
      ) {
        return false
      }
    }

    if ('agentId' in target) {
      if (
        token === orchestrationPolicyRequestToken &&
        orchestrationCapabilityTargetKey.value === targetKey
      ) {
        draftStore.orchestrationPolicy = policy
        return true
      }
      return false
    }

    const receipt = await orchestrationClient.setPolicy(target.sessionId, policy)
    if (
      token !== orchestrationPolicyRequestToken ||
      orchestrationCapabilityTargetKey.value !== targetKey ||
      sessionStore.activeSessionId !== target.sessionId
    ) {
      return false
    }
    orchestrationCapability.value = receipt.capability
    orchestrationCapabilityLoadFailed.value = false
    sessionStore.applyConfirmedOrchestrationPolicy(target.sessionId, receipt.policy)
    return receipt.applied && receipt.policy === policy
  } catch (error) {
    if (
      token !== orchestrationPolicyRequestToken ||
      orchestrationCapabilityTargetKey.value !== targetKey
    ) {
      return false
    }
    orchestrationCapabilityLoadFailed.value = true
    console.warn('[ChatStatusBar] Failed to set orchestration policy:', error)
    return false
  } finally {
    if (token === orchestrationPolicyRequestToken) {
      isOrchestrationPolicySaving.value = false
    }
  }
}

async function selectPermissionMode(mode: PermissionMode) {
  if (!canSelectPermissionMode.value) return
  if (permissionMode.value === mode) return

  permissionMode.value = mode
  const sessionId = sessionStore.activeSessionId
  if (!sessionId) {
    draftStore.permissionMode = mode
    return
  }
  try {
    await sessionClient.setPermissionMode(sessionId, mode)
  } catch (error) {
    console.warn('[ChatStatusBar] Failed to set permission mode:', error)
  }
}

defineExpose({
  acpConfigState,
  isAcpConfigLoading,
  localSettings,
  permissionMode,
  orchestrationCapability,
  proactiveCollaborationEnabled,
  showOrchestrationControl,
  showSystemPromptSection,
  showReasoningEffort,
  onTemperatureInput,
  commitTemperatureInput,
  onContextLengthInput,
  commitContextLengthInput,
  onMaxTokensInput,
  commitMaxTokensInput,
  onTimeoutInput,
  commitTimeoutInput,
  onThinkingBudgetInput,
  commitThinkingBudgetInput,
  onThinkingBudgetToggle,
  stepTemperature,
  stepContextLength,
  stepMaxTokens,
  stepTimeout,
  stepThinkingBudget,
  onProactiveCollaborationToggle,
  selectModel: changeModelSelection,
  openModelPicker
})
</script>
