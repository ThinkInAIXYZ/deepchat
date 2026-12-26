import { cleanup, effect, Image, openUrl, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { Window } from 'nsh/desktop'
import {
  isValidElicitationFormat,
  readElicitationFields,
  type ElicitationField
} from '@shared/types/elicitation'
import type {
  McpAppConsentRequestPayload,
  McpElicitationDecision,
  McpElicitationRequestPayload,
  McpSamplingDecision,
  McpSamplingRequestPayload
} from '@shared/types/mcp'
import { coreStatus, createMcpClient } from '../../api'
import {
  availableModels,
  catalogLoaded,
  loadModelCatalog,
  selectedModelId,
  selectedProviderId
} from '../../stores/modelCatalogStore'
import { Badge, Button, Checkbox, Dialog, Icon, InlineError, Input, Select, tr } from '../../ui'
import { AcpElicitationDialog } from '../cli/AcpElicitationDialog'

const MAX_PENDING_REQUESTS = 32

function buildInitialElicitationValues(req: McpElicitationRequestPayload): Record<string, unknown> {
  const fields = readElicitationFields(req.requestedSchema)
  const values: Record<string, unknown> = {}
  for (const field of fields) {
    if (field.defaultValue !== undefined) {
      values[field.name] = field.defaultValue
    }
  }
  return values
}

function validateElicitationValues(
  fields: ElicitationField[],
  values: Record<string, unknown>
): { content: Record<string, unknown> | null; errors: Record<string, string> } {
  const errors: Record<string, string> = {}
  const content: Record<string, unknown> = {}

  for (const field of fields) {
    const value = values[field.name]
    const missing =
      value === undefined ||
      value === null ||
      (typeof value === 'string' && !value.trim()) ||
      (field.type === 'multi-select' && Array.isArray(value) && value.length === 0)

    if (field.required && missing) {
      errors[field.name] = 'required'
      continue
    }
    if (missing) {
      continue
    }

    if (field.type === 'number' || field.type === 'integer') {
      const parsed = typeof value === 'number' ? value : Number(String(value).trim())
      if (!Number.isFinite(parsed) || (field.type === 'integer' && !Number.isInteger(parsed))) {
        errors[field.name] = field.type
        continue
      }
      if (
        (field.minimum !== undefined && parsed < field.minimum) ||
        (field.maximum !== undefined && parsed > field.maximum)
      ) {
        errors[field.name] = 'range'
        continue
      }
      content[field.name] = parsed
      continue
    }

    if (field.type === 'multi-select') {
      if (
        !Array.isArray(value) ||
        !value.every((entry) => typeof entry === 'string') ||
        (field.minItems !== undefined && value.length < field.minItems) ||
        (field.maxItems !== undefined && value.length > field.maxItems) ||
        value.some((entry) => !field.options?.some((opt) => opt.value === entry))
      ) {
        errors[field.name] = 'selection'
        continue
      }
      content[field.name] = value
      continue
    }

    if (
      field.type === 'single-select' &&
      (typeof value !== 'string' || !field.options?.some((opt) => opt.value === value))
    ) {
      errors[field.name] = 'selection'
      continue
    }

    if (field.type === 'boolean' && typeof value !== 'boolean') {
      errors[field.name] = 'boolean'
      continue
    }

    if (
      typeof value === 'string' &&
      ((field.minLength !== undefined && value.length < field.minLength) ||
        (field.maxLength !== undefined && value.length > field.maxLength))
    ) {
      errors[field.name] = 'length'
      continue
    }

    if (typeof value === 'string' && !isValidElicitationFormat(value, field.format)) {
      errors[field.name] = 'format'
      continue
    }

    content[field.name] = value
  }

  return {
    content: Object.keys(errors).length === 0 ? content : null,
    errors
  }
}

function encodeModelChoice(providerId: string, modelId: string): string {
  return `${providerId}::${modelId}`
}

function decodeModelChoice(encoded: string): { providerId: string; modelId: string } | null {
  const idx = encoded.indexOf('::')
  if (idx <= 0) return null
  const providerId = encoded.slice(0, idx)
  const modelId = encoded.slice(idx + 2)
  return providerId && modelId ? { providerId, modelId } : null
}

function buildPreferenceSummary(
  req: McpSamplingRequestPayload
): Array<{ key: string; label: string; value: string }> {
  const prefs = req.modelPreferences
  if (!prefs) return []
  const entries: Array<{ key: string; label: string; value: string }> = []
  if (typeof prefs.costPriority === 'number') {
    entries.push({
      key: 'cost',
      label: tr('mcp.sampling.preference.cost'),
      value: prefs.costPriority.toFixed(2)
    })
  }
  if (typeof prefs.speedPriority === 'number') {
    entries.push({
      key: 'speed',
      label: tr('mcp.sampling.preference.speed'),
      value: prefs.speedPriority.toFixed(2)
    })
  }
  if (typeof prefs.intelligencePriority === 'number') {
    entries.push({
      key: 'intelligence',
      label: tr('mcp.sampling.preference.intelligence'),
      value: prefs.intelligencePriority.toFixed(2)
    })
  }
  if (Array.isArray(prefs.hints) && prefs.hints.length > 0) {
    entries.push({
      key: 'hints',
      label: tr('mcp.sampling.preference.hints'),
      value: prefs.hints.map((h) => h?.name ?? tr('mcp.sampling.unknownHint')).join(', ')
    })
  }
  return entries
}

export function McpOverlaysHost() {
  const consentQueue = signal<McpAppConsentRequestPayload[]>([])

  // E12 + E13: Full typed MCP Elicitation queue with strictly per-requestId isolated state.
  const elicitationQueue = signal<McpElicitationRequestPayload[]>([])
  const elicitationValuesById = signal<Record<string, Record<string, unknown>>>({})
  const elicitationErrorsById = signal<Record<string, Record<string, string>>>({})
  const elicitationSubmittingId = signal<string | null>(null)

  // E14: Full MCP Sampling queue with systemPrompt, messages, maxTokens, preferences & model selection.
  const samplingQueue = signal<McpSamplingRequestPayload[]>([])
  const samplingSubmittingId = signal<string | null>(null)
  const samplingSelectedModelById = signal<Record<string, string>>({})
  const samplingSystemPromptOpen = signal(false)
  const samplingPrefsOpen = signal(false)

  const clearElicitationState = (requestId: string) => {
    elicitationQueue.update((list) => list.filter((item) => item.requestId !== requestId))
    elicitationValuesById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
    elicitationErrorsById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
    if (elicitationSubmittingId() === requestId) {
      elicitationSubmittingId.set(null)
    }
  }

  const clearSamplingState = (requestId: string) => {
    samplingQueue.update((list) => list.filter((item) => item.requestId !== requestId))
    samplingSelectedModelById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
    if (samplingSubmittingId() === requestId) {
      samplingSubmittingId.set(null)
    }
    samplingSystemPromptOpen.set(false)
    samplingPrefsOpen.set(false)
  }

  const eligibleModelsFor = (req: McpSamplingRequestPayload) => {
    const all = availableModels()
    return req.requiresVision ? all.filter((m) => m.vision) : all
  }

  const pickDefaultModelFor = (req: McpSamplingRequestPayload): string => {
    const eligible = eligibleModelsFor(req)
    if (eligible.length === 0) return ''
    const activeProv = selectedProviderId()
    const activeMod = selectedModelId()
    const activeMatch = eligible.find((m) => m.providerId === activeProv && m.id === activeMod)
    const chosen = activeMatch ?? eligible[0]
    return encodeModelChoice(chosen.providerId, chosen.id)
  }

  try {
    const client = createMcpClient()
    const offConsent = client.onAppConsentRequest((ev) => {
      if (consentQueue().some((item) => item.requestId === ev.request.requestId)) return
      consentQueue.update((list) => [...list, ev.request])
    })

    const offElicit = client.onElicitationRequest((ev) => {
      const req = ev.request
      if (!req?.requestId) return
      if (elicitationQueue().some((item) => item.requestId === req.requestId)) return
      if (elicitationQueue().length >= MAX_PENDING_REQUESTS) {
        if (coreStatus().state === 'ready') {
          void client
            .cancelElicitationRequest(req.requestId, 'Too many pending elicitation requests')
            .catch(() => {})
        }
        return
      }
      elicitationValuesById.update((map) => ({
        ...map,
        [req.requestId]: buildInitialElicitationValues(req)
      }))
      elicitationErrorsById.update((map) => ({
        ...map,
        [req.requestId]: {}
      }))
      elicitationQueue.update((list) => [...list, req])
    })

    const offElicitDecision = client.onElicitationDecision((ev) => {
      const reqId = ev.decision?.requestId
      if (reqId) clearElicitationState(reqId)
    })

    const offElicitCancel = client.onElicitationCancelled((ev) => {
      if (ev.requestId) clearElicitationState(ev.requestId)
    })

    const offSampling = client.onSamplingRequest((ev) => {
      const req = ev.request as McpSamplingRequestPayload | undefined
      if (!req?.requestId) return
      if (samplingQueue().some((item) => item.requestId === req.requestId)) return
      if (samplingQueue().length >= MAX_PENDING_REQUESTS) {
        if (coreStatus().state === 'ready') {
          void client
            .cancelSamplingRequest(req.requestId, 'Too many pending sampling requests')
            .catch(() => {})
        }
        return
      }
      if (!catalogLoaded() && coreStatus().state === 'ready') {
        void loadModelCatalog()
      }
      const normalized: McpSamplingRequestPayload = {
        requestId: req.requestId,
        serverName: req.serverName || tr('mcp.sampling.unknownServer'),
        serverLabel: req.serverLabel,
        serverId: req.serverId,
        configGeneration: req.configGeneration,
        bindingHash: req.bindingHash,
        systemPrompt: req.systemPrompt,
        maxTokens: req.maxTokens,
        modelPreferences: req.modelPreferences,
        requiresVision: Boolean(req.requiresVision),
        messages: Array.isArray(req.messages) ? req.messages : []
      }
      const defaultKey = pickDefaultModelFor(normalized)
      samplingSelectedModelById.update((map) => ({ ...map, [normalized.requestId]: defaultKey }))
      samplingQueue.update((list) => [...list, normalized])
    })

    const offSamplingDecision = client.onSamplingDecision((ev) => {
      const decision = ev.decision as McpSamplingDecision | undefined
      if (decision?.requestId) clearSamplingState(decision.requestId)
    })

    const offSamplingCancel = client.onSamplingCancelled((ev) => {
      if (ev.requestId) clearSamplingState(ev.requestId)
    })

    cleanup(() => {
      offConsent()
      offElicit()
      offElicitDecision()
      offElicitCancel()
      offSampling()
      offSamplingDecision()
      offSamplingCancel()
    })
  } catch {
    // standalone preview/test mode
  }

  const activeConsent = () => consentQueue()[0] ?? null
  const activeElicitation = () => elicitationQueue()[0] ?? null
  const activeSampling = () => samplingQueue()[0] ?? null

  let lastFocusedPromptKey: string | null = null
  effect(() => {
    const consentId = activeConsent()?.requestId
    const elicitId = activeElicitation()?.requestId
    const samplingId = activeSampling()?.requestId
    const key = consentId
      ? `consent:${consentId}`
      : elicitId
        ? `elicit:${elicitId}`
        : samplingId
          ? `sampling:${samplingId}`
          : null
    if (!key) {
      lastFocusedPromptKey = null
      return
    }
    if (key === lastFocusedPromptKey) return
    lastFocusedPromptKey = key
    try {
      Window.get('main')?.focus()
    } catch {
      // ignore in headless/test environments
    }
  })

  // If the model catalog finishes loading while a sampling request is open, pick a default model.
  effect(() => {
    const req = activeSampling()
    const models = availableModels()
    if (!req || models.length === 0) return
    const currentKey = samplingSelectedModelById()[req.requestId]
    const currentDecoded = currentKey ? decodeModelChoice(currentKey) : null
    const eligible = eligibleModelsFor(req)
    const stillValid =
      currentDecoded &&
      eligible.some(
        (m) => m.providerId === currentDecoded.providerId && m.id === currentDecoded.modelId
      )
    if (!stillValid && eligible.length > 0) {
      const fallback = pickDefaultModelFor(req)
      queueMicrotask(() => {
        samplingSelectedModelById.update((map) => ({ ...map, [req.requestId]: fallback }))
      })
    }
  })

  const resolveConsent = (approved: boolean) => {
    const req = activeConsent()
    if (!req) return
    consentQueue.update((list) => list.filter((item) => item.requestId !== req.requestId))
    if (coreStatus().state === 'ready') {
      void createMcpClient()
        .submitAppConsent(req.requestId, approved)
        .catch(() => {})
    }
  }

  const setElicitationFieldValue = (requestId: string, fieldName: string, value: unknown) => {
    elicitationValuesById.update((map) => ({
      ...map,
      [requestId]: { ...map[requestId], [fieldName]: value }
    }))
    elicitationErrorsById.update((map) => {
      const errs = map[requestId]
      if (!errs || !(fieldName in errs)) return map
      const nextErrs = { ...errs }
      delete nextErrs[fieldName]
      return { ...map, [requestId]: nextErrs }
    })
  }

  const submitElicitation = async (
    req: McpElicitationRequestPayload,
    action: McpElicitationDecision['action']
  ) => {
    if (elicitationSubmittingId() === req.requestId) return

    let content: Record<string, unknown> | undefined
    if (action === 'accept' && req.mode === 'form') {
      const fields = readElicitationFields(req.requestedSchema)
      const values = elicitationValuesById()[req.requestId] ?? {}
      const result = validateElicitationValues(fields, values)
      elicitationErrorsById.update((map) => ({ ...map, [req.requestId]: result.errors }))
      if (result.content === null) {
        return
      }
      content = result.content
    }

    elicitationSubmittingId.set(req.requestId)
    try {
      if (coreStatus().state === 'ready') {
        await createMcpClient().submitElicitationDecision({
          requestId: req.requestId,
          action,
          ...(action === 'accept' && req.mode === 'form' ? { content } : {})
        })
      }
    } catch (error) {
      console.warn('[McpOverlaysHost] Failed to submit elicitation decision:', error)
      if (coreStatus().state === 'ready') {
        void createMcpClient()
          .cancelElicitationRequest(req.requestId, 'Elicitation decision submission failed')
          .catch(() => {})
      }
    } finally {
      clearElicitationState(req.requestId)
    }
  }

  const submitSampling = async (
    req: McpSamplingRequestPayload,
    approved: boolean,
    reason?: string
  ) => {
    if (samplingSubmittingId() === req.requestId) return

    let providerId: string | undefined
    let modelId: string | undefined
    if (approved) {
      const encoded = samplingSelectedModelById()[req.requestId] ?? ''
      const decoded = decodeModelChoice(encoded)
      if (!decoded) return
      providerId = decoded.providerId
      modelId = decoded.modelId
    }

    samplingSubmittingId.set(req.requestId)
    try {
      if (coreStatus().state === 'ready') {
        await createMcpClient().submitSamplingDecision({
          requestId: req.requestId,
          approved,
          ...(approved ? { providerId, modelId } : { reason })
        })
      }
    } catch (error) {
      console.warn('[McpOverlaysHost] Failed to submit sampling decision:', error)
      if (coreStatus().state === 'ready') {
        void createMcpClient()
          .cancelSamplingRequest(req.requestId, 'Sampling decision submission failed')
          .catch(() => {})
      }
    } finally {
      clearSamplingState(req.requestId)
    }
  }

  return (
    <View>
      <AcpElicitationDialog />

      <If when={activeConsent()}>
        {(req) => (
          <Dialog
            open
            testID="mcp-consent-dialog"
            title={tr('mcp.apps.consent.title')}
            description={`Server "${req().serverName}" requested ${req().kind} approval.`}
            onClose={() => resolveConsent(false)}
            footer={
              <>
                <Button
                  variant="destructive"
                  label={tr('mcp.apps.consent.deny')}
                  onPress={() => resolveConsent(false)}
                />
                <Button
                  variant="primary"
                  label={tr('mcp.apps.consent.allowOnce')}
                  onPress={() => resolveConsent(true)}
                />
              </>
            }
          >
            <View class="gap-2">
              <Badge label={req().kind} variant="warning" />
              <Text class="text-xs text-muted-foreground">{req().detail}</Text>
            </View>
          </Dialog>
        )}
      </If>

      <If when={activeElicitation()}>
        {(req) => {
          const fields = () => readElicitationFields(req().requestedSchema)
          const values = () => elicitationValuesById()[req().requestId] ?? {}
          const errors = () => elicitationErrorsById()[req().requestId] ?? {}
          const isSubmitting = () => elicitationSubmittingId() === req().requestId

          return (
            <Dialog
              open
              width={540}
              testID="mcp-elicitation-dialog"
              title={tr('mcp.elicitation.title', {
                server: req().serverName || tr('mcp.sampling.unknownServer')
              })}
              description={req().message}
              onClose={() => {
                if (!isSubmitting()) {
                  void submitElicitation(req(), 'cancel')
                }
              }}
              footer={
                <>
                  <Button
                    testID="mcp-elicitation-decline-btn"
                    variant="outline"
                    label={tr('mcp.elicitation.decline')}
                    disabled={isSubmitting()}
                    onPress={() => void submitElicitation(req(), 'decline')}
                  />
                  <Button
                    testID="mcp-elicitation-accept-btn"
                    variant="primary"
                    label={tr('mcp.elicitation.accept')}
                    loading={isSubmitting()}
                    onPress={() => void submitElicitation(req(), 'accept')}
                  />
                </>
              }
            >
              <View class="gap-3">
                <If when={elicitationQueue().length > 1}>
                  <View class="flex-row">
                    <Badge label={`1 / ${elicitationQueue().length}`} variant="secondary" />
                  </View>
                </If>

                <If when={req().mode === 'form'}>
                  <Scroll style={{ maxHeight: 340 }}>
                    <View class="gap-3 pr-1">
                      <Each of={fields()}>
                        {(field) => {
                          const fieldErr = () => errors()[field().name]
                          const fieldVal = () => values()[field().name]

                          return (
                            <View class="gap-1.5">
                              <Text class="text-xs font-medium text-foreground">
                                {field().title}
                                {field().required ? ' *' : ''}
                              </Text>
                              <If when={Boolean(field().description)}>
                                <Text class="text-xs text-muted-foreground">
                                  {field().description}
                                </Text>
                              </If>

                              <If when={field().type === 'boolean'}>
                                <Checkbox
                                  testID={`mcp-elicit-field-${field().name}`}
                                  checked={Boolean(fieldVal())}
                                  disabled={isSubmitting()}
                                  label={field().title}
                                  onChange={(checked) =>
                                    setElicitationFieldValue(req().requestId, field().name, checked)
                                  }
                                />
                              </If>

                              <If when={field().type === 'single-select'}>
                                <Select
                                  testID={`mcp-elicit-field-${field().name}`}
                                  value={
                                    typeof fieldVal() === 'string' ? (fieldVal() as string) : null
                                  }
                                  placeholder={tr('mcp.elicitation.selectValue')}
                                  disabled={isSubmitting()}
                                  items={(field().options ?? []).map((opt) => ({
                                    value: opt.value,
                                    title: opt.title
                                  }))}
                                  onChange={(val) =>
                                    setElicitationFieldValue(
                                      req().requestId,
                                      field().name,
                                      val ?? ''
                                    )
                                  }
                                />
                              </If>

                              <If when={field().type === 'multi-select'}>
                                <View class="gap-1.5">
                                  <Each of={field().options ?? []}>
                                    {(opt) => {
                                      const selected = () => {
                                        const cur = fieldVal()
                                        return Array.isArray(cur) && cur.includes(opt().value)
                                      }
                                      return (
                                        <Checkbox
                                          checked={selected()}
                                          disabled={isSubmitting()}
                                          label={opt().title}
                                          onChange={(checked) => {
                                            const cur = fieldVal()
                                            const next = new Set(
                                              Array.isArray(cur) ? (cur as string[]) : []
                                            )
                                            if (checked) next.add(opt().value)
                                            else next.delete(opt().value)
                                            setElicitationFieldValue(
                                              req().requestId,
                                              field().name,
                                              Array.from(next)
                                            )
                                          }}
                                        />
                                      )
                                    }}
                                  </Each>
                                </View>
                              </If>

                              <If
                                when={
                                  field().type !== 'boolean' &&
                                  field().type !== 'single-select' &&
                                  field().type !== 'multi-select'
                                }
                              >
                                <Input
                                  testID={`mcp-elicit-field-${field().name}`}
                                  value={fieldVal() === undefined ? '' : String(fieldVal())}
                                  readonly={isSubmitting()}
                                  maxLength={field().maxLength}
                                  placeholder={
                                    field().format === 'date'
                                      ? 'YYYY-MM-DD'
                                      : field().format === 'email'
                                        ? 'name@example.com'
                                        : field().format === 'uri'
                                          ? 'https://...'
                                          : field().type === 'integer'
                                            ? '0'
                                            : undefined
                                  }
                                  onChange={(val) =>
                                    setElicitationFieldValue(req().requestId, field().name, val)
                                  }
                                />
                              </If>

                              <If when={Boolean(fieldErr())}>
                                <Text class="text-xs text-destructive">
                                  {tr(`mcp.elicitation.error.${fieldErr()}`)}
                                </Text>
                              </If>
                            </View>
                          )
                        }}
                      </Each>

                      <If when={fields().length === 0}>
                        <Text class="text-xs text-muted-foreground">
                          {tr('mcp.elicitation.noFields')}
                        </Text>
                      </If>
                    </View>
                  </Scroll>
                </If>

                <If when={req().mode === 'url' && Boolean(req().url)}>
                  <View class="gap-2 rounded-md border border-border bg-muted/40 p-3">
                    <Text class="text-xs font-mono text-foreground">{req().url}</Text>
                    <View class="flex-row">
                      <Button
                        variant="outline"
                        size="sm"
                        icon="external-link"
                        label={tr('mcp.elicitation.openLink')}
                        onPress={() => {
                          if (req().url) void openUrl(req().url!)
                        }}
                      />
                    </View>
                  </View>
                </If>
              </View>
            </Dialog>
          )
        }}
      </If>

      <If when={activeSampling()}>
        {(req) => {
          const isSubmitting = () => samplingSubmittingId() === req().requestId
          const eligibleModels = () => eligibleModelsFor(req())
          const selectedModelKey = () => samplingSelectedModelById()[req().requestId] ?? ''
          const modelItems = () =>
            eligibleModels().map((m) => ({
              value: encodeModelChoice(m.providerId, m.id),
              title: `${m.name} (${m.providerId})`
            }))
          const prefSummary = () => buildPreferenceSummary(req())
          const canApprove = () =>
            !isSubmitting() && eligibleModels().length > 0 && Boolean(selectedModelKey())

          return (
            <Dialog
              open
              width={660}
              testID="mcp-sampling-dialog"
              title={tr('mcp.sampling.title', {
                server: req().serverLabel || req().serverName || tr('mcp.sampling.unknownServer')
              })}
              description={tr('mcp.sampling.description')}
              onClose={() => {
                if (!isSubmitting()) {
                  void submitSampling(req(), false, 'User dismissed sampling request')
                }
              }}
              footer={
                <>
                  <Button
                    testID="mcp-sampling-reject-btn"
                    variant="destructive"
                    label={tr('mcp.sampling.reject')}
                    disabled={isSubmitting()}
                    onPress={() =>
                      void submitSampling(req(), false, 'User rejected sampling request')
                    }
                  />
                  <Button
                    testID="mcp-sampling-approve-btn"
                    variant="primary"
                    label={
                      isSubmitting()
                        ? tr('mcp.sampling.confirming')
                        : tr('mcp.sampling.sendResponse')
                    }
                    loading={isSubmitting()}
                    disabled={!canApprove()}
                    onPress={() => void submitSampling(req(), true)}
                  />
                </>
              }
            >
              <View class="gap-3">
                <View class="flex-row items-center flex-wrap gap-2">
                  <Badge label={req().serverLabel || req().serverName} variant="info" />
                  <If when={typeof req().maxTokens === 'number' && (req().maxTokens ?? 0) > 0}>
                    <Badge
                      label={tr('mcp.sampling.maxTokensInfo', {
                        maxTokens: req().maxTokens ?? 0
                      })}
                      variant="outline"
                    />
                  </If>
                  <If when={samplingQueue().length > 1}>
                    <Badge label={`1 / ${samplingQueue().length}`} variant="secondary" />
                  </If>
                </View>

                <If when={Boolean(req().systemPrompt)}>
                  <View class="rounded-md border border-border bg-muted/30 overflow-hidden">
                    <BaseButton
                      testID="mcp-sampling-system-prompt-toggle"
                      onPress={() => samplingSystemPromptOpen.update((v) => !v)}
                      class="w-full px-3 py-2 flex-row items-center justify-between gap-2 hover:bg-accent/40"
                    >
                      <Text class="text-xs font-semibold text-muted-foreground">
                        {tr('mcp.sampling.systemPrompt')}
                      </Text>
                      <Icon
                        name={samplingSystemPromptOpen() ? 'chevron-down' : 'chevron-right'}
                        size={14}
                        color={token('muted-foreground')}
                      />
                    </BaseButton>
                    <If when={samplingSystemPromptOpen()}>
                      <Scroll style={{ maxHeight: 140 }}>
                        <View class="px-3 pb-2.5 border-t border-border pt-2">
                          <Text class="text-xs text-foreground">{req().systemPrompt}</Text>
                        </View>
                      </Scroll>
                    </If>
                  </View>
                </If>

                <View class="gap-1.5">
                  <Text class="text-xs font-semibold text-muted-foreground">
                    {tr('mcp.sampling.messagesTitle')} ({req().messages.length})
                  </Text>
                  <Scroll style={{ maxHeight: 220 }}>
                    <View class="gap-2 pr-1">
                      <Each of={req().messages}>
                        {(msg) => (
                          <View class="rounded-md border border-border bg-background p-2.5 gap-1.5">
                            <View class="flex-row items-center justify-between gap-2">
                              <Badge label={msg().role} variant="outline" />
                              <Text class="text-xs text-muted-foreground">
                                {tr(`mcp.sampling.contentType.${msg().type}`)}
                              </Text>
                            </View>
                            <If when={msg().type === 'text'}>
                              <Text class="text-xs text-foreground">{msg().text ?? ''}</Text>
                            </If>
                            <If when={msg().type === 'image'}>
                              <View class="gap-1">
                                <If when={Boolean(msg().dataUrl)}>
                                  <Image
                                    src={msg().dataUrl!}
                                    style={{ width: 200, height: 120 }}
                                    class="rounded border border-border"
                                  />
                                </If>
                                <Text class="text-xs text-muted-foreground">
                                  {msg().mimeType || tr('mcp.sampling.unknownMime')}
                                </Text>
                              </View>
                            </If>
                            <If when={msg().type === 'audio'}>
                              <View class="flex-row items-center gap-2">
                                <Icon name="mic" size={14} color={token('muted-foreground')} />
                                <Text class="text-xs text-muted-foreground">
                                  {msg().mimeType || tr('mcp.sampling.unknownMime')}
                                </Text>
                              </View>
                            </If>
                          </View>
                        )}
                      </Each>
                    </View>
                  </Scroll>
                </View>

                <If when={prefSummary().length > 0}>
                  <View class="rounded-md border border-border bg-muted/30 overflow-hidden">
                    <BaseButton
                      onPress={() => samplingPrefsOpen.update((v) => !v)}
                      class="w-full px-3 py-2 flex-row items-center justify-between gap-2 hover:bg-accent/40"
                    >
                      <Text class="text-xs font-semibold text-muted-foreground">
                        {tr('mcp.sampling.preferencesTitle')}
                      </Text>
                      <Icon
                        name={samplingPrefsOpen() ? 'chevron-down' : 'chevron-right'}
                        size={14}
                        color={token('muted-foreground')}
                      />
                    </BaseButton>
                    <If when={samplingPrefsOpen()}>
                      <View class="px-3 pb-2.5 border-t border-border pt-2 gap-1">
                        <Each of={prefSummary()}>
                          {(entry) => (
                            <View class="flex-row items-center gap-2">
                              <Text class="text-xs font-medium text-muted-foreground">
                                {entry().label}:
                              </Text>
                              <Text class="text-xs text-foreground">{entry().value}</Text>
                            </View>
                          )}
                        </Each>
                      </View>
                    </If>
                  </View>
                </If>

                <If when={typeof req().maxTokens === 'number' && (req().maxTokens ?? 0) > 0}>
                  <View class="rounded-md bg-muted/30 px-3 py-1.5">
                    <Text class="text-xs text-muted-foreground">
                      {tr('mcp.sampling.maxTokensInfo', { maxTokens: req().maxTokens ?? 0 })}
                    </Text>
                  </View>
                </If>

                <View class="gap-1.5">
                  <Select
                    testID="mcp-sampling-model-select"
                    label={tr('mcp.sampling.respondWith')}
                    value={selectedModelKey() || null}
                    placeholder={tr('mcp.sampling.selectModel')}
                    disabled={isSubmitting() || eligibleModels().length === 0}
                    items={modelItems()}
                    onChange={(val) => {
                      if (val) {
                        samplingSelectedModelById.update((map) => ({
                          ...map,
                          [req().requestId]: val
                        }))
                      }
                    }}
                  />
                  <If when={eligibleModels().length === 0}>
                    <InlineError
                      message={
                        req().requiresVision
                          ? tr('mcp.sampling.noVisionModels')
                          : tr('mcp.sampling.noModels')
                      }
                    />
                  </If>
                </View>
              </View>
            </Dialog>
          )
        }}
      </If>
    </View>
  )
}
