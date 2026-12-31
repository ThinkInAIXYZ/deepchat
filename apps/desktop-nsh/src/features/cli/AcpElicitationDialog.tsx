import { cleanup, effect, openUrl, Scroll, signal, Text, View } from 'nsh'
import type {
  AcpElicitationDecision,
  AcpElicitationField,
  AcpElicitationValue,
  AcpElicitationView
} from '@shared/types/acp-elicitation'
import { isValidElicitationFormat } from '@shared/types/elicitation'
import { createAcpExtensionsClient } from '../../api'
import { coreStatus } from '../../api'
import { activeSessionId } from '../../stores/sessionStore'
import { Badge, Button, Checkbox, Dialog, InlineError, Input, RadioGroup, tr } from '../../ui'

function orderFields(fields: AcpElicitationField[]): AcpElicitationField[] {
  const ordered: AcpElicitationField[] = []
  for (const field of fields) {
    if (field.noteFor || field.customAnswerFor) continue
    ordered.push(
      field,
      ...fields.filter(
        (entry) => entry.customAnswerFor === field.name || entry.noteFor === field.name
      )
    )
  }
  return ordered
}

function isFieldReplacedByCustom(
  field: AcpElicitationField,
  allFields: AcpElicitationField[],
  values: Record<string, unknown>
): boolean {
  return allFields.some(
    (entry) =>
      entry.customAnswerFor === field.name &&
      typeof values[entry.name] === 'string' &&
      String(values[entry.name]).trim().length > 0
  )
}

function buildInitialFieldValues(fields: AcpElicitationField[]): Record<string, unknown> {
  const defaults: Record<string, unknown> = {}
  for (const field of fields) {
    if (field.secret) continue
    const val = field.defaultValue
    if (
      typeof val === 'string' ||
      typeof val === 'number' ||
      typeof val === 'boolean' ||
      (Array.isArray(val) && val.every((item) => typeof item === 'string'))
    ) {
      defaults[field.name] = val
    }
  }
  return defaults
}

function validateAcpElicitationForm(
  request: AcpElicitationView,
  rawValues: Record<string, unknown>
): { content: Record<string, AcpElicitationValue> | null; errors: Record<string, string> } {
  const errors: Record<string, string> = {}
  const content: Record<string, AcpElicitationValue> = {}

  for (const field of request.fields) {
    if (isFieldReplacedByCustom(field, request.fields, rawValues)) {
      continue
    }
    const raw = rawValues[field.name]
    const isMissing =
      raw === undefined ||
      raw === null ||
      (typeof raw === 'string' && raw.trim().length === 0) ||
      (Array.isArray(raw) && raw.length === 0)

    if (field.required && field.type !== 'boolean' && isMissing) {
      errors[field.name] = 'required'
      continue
    }
    if (isMissing) {
      if (field.type === 'boolean' && field.required) {
        content[field.name] = false
      }
      continue
    }

    if (field.type === 'boolean') {
      content[field.name] = Boolean(raw)
      continue
    }

    if (field.type === 'number' || field.type === 'integer') {
      const parsed = typeof raw === 'number' ? raw : Number(String(raw).trim())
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
      const arr = Array.isArray(raw) ? raw.filter((v): v is string => typeof v === 'string') : []
      if (
        (field.minItems !== undefined && arr.length < field.minItems) ||
        (field.maxItems !== undefined && arr.length > field.maxItems) ||
        (field.options && arr.some((entry) => !field.options?.some((opt) => opt.value === entry)))
      ) {
        errors[field.name] = 'selection'
        continue
      }
      content[field.name] = arr
      continue
    }

    if (field.type === 'single-select') {
      const str = String(raw)
      if (field.options && !field.options.some((opt) => opt.value === str)) {
        errors[field.name] = 'selection'
        continue
      }
      content[field.name] = str
      continue
    }

    const str = String(raw)
    if (
      (field.minLength !== undefined && str.length < field.minLength) ||
      (field.maxLength !== undefined && str.length > field.maxLength)
    ) {
      errors[field.name] = 'length'
      continue
    }
    if (!isValidElicitationFormat(str, field.format)) {
      errors[field.name] = 'format'
      continue
    }
    content[field.name] = str
  }

  return {
    content: Object.keys(errors).length === 0 ? content : null,
    errors
  }
}

function formatHost(url?: string): string {
  if (!url) return ''
  try {
    return new URL(url).host
  } catch {
    return ''
  }
}

function formatExpiry(expiresAt?: number): string {
  if (!expiresAt || !Number.isFinite(expiresAt)) return ''
  try {
    return new Date(expiresAt).toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit'
    })
  } catch {
    return ''
  }
}

/**
 * Host dialog for ACP structured elicitation (`acp.elicitation.list` / `acp.elicitation.respond`).
 * Kept strictly separate from MCP elicitation and CLI control-plane approvals so ACP agents
 * always receive responses matching their exact requestId and typed schema.
 */
export function AcpElicitationDialog() {
  const requests = signal<AcpElicitationView[]>([])
  const valuesById = signal<Record<string, Record<string, unknown>>>({})
  const fieldErrorsById = signal<Record<string, Record<string, string>>>({})
  const submitErrorById = signal<Record<string, string>>({})
  const busyIds = signal<Record<string, boolean>>({})

  const submittedIds = new Set<string>()
  let refreshSequence = 0
  let lastSnapshotVersion = -1
  let hydratedCoreReady = false
  let lastSeenSessionId: string | null = activeSessionId()

  const clearAllState = () => {
    refreshSequence += 1
    lastSnapshotVersion = -1
    submittedIds.clear()
    requests.set([])
    valuesById.set({})
    fieldErrorsById.set({})
    submitErrorById.set({})
    busyIds.set({})
  }

  const pruneRequestState = (requestId: string) => {
    valuesById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
    fieldErrorsById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
    submitErrorById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
    busyIds.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
  }

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    const seq = ++refreshSequence
    try {
      const snapshot = await createAcpExtensionsClient().listElicitations()
      if (seq !== refreshSequence) return
      if (typeof snapshot?.version === 'number') {
        if (snapshot.version < lastSnapshotVersion) return
        lastSnapshotVersion = snapshot.version
      }
      const nextList = Array.isArray(snapshot?.requests) ? snapshot.requests : []
      const serverIds = new Set(nextList.map((entry) => entry.requestId))
      for (const submittedId of Array.from(submittedIds)) {
        if (!serverIds.has(submittedId)) {
          submittedIds.delete(submittedId)
        }
      }
      const now = Date.now()
      const activeList = nextList.filter(
        (entry) =>
          !submittedIds.has(entry.requestId) &&
          (entry.expiresAt === undefined || entry.expiresAt > now)
      )
      requests.set(activeList)

      const activeIds = new Set(activeList.map((entry) => entry.requestId))
      for (const existingId of Object.keys(valuesById())) {
        if (!activeIds.has(existingId)) {
          pruneRequestState(existingId)
        }
      }
      valuesById.update((map) => {
        let changed = false
        const next = { ...map }
        for (const entry of activeList) {
          if (!(entry.requestId in next)) {
            next[entry.requestId] = buildInitialFieldValues(entry.fields)
            changed = true
          }
        }
        return changed ? next : map
      })
    } catch {
      // ignore offline or non-main-window errors
    }
  }

  try {
    const client = createAcpExtensionsClient()
    const offChanged = client.onElicitationChanged(() => {
      void refresh()
    })
    cleanup(() => {
      offChanged()
      clearAllState()
    })
  } catch {
    // standalone preview/test mode
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydratedCoreReady) {
      hydratedCoreReady = true
      lastSnapshotVersion = -1
      queueMicrotask(() => void refresh())
    } else if (!ready) {
      hydratedCoreReady = false
      queueMicrotask(() => clearAllState())
    }
  })

  effect(() => {
    const sid = activeSessionId()
    if (sid === lastSeenSessionId) return
    lastSeenSessionId = sid
    if (coreStatus().state === 'ready') {
      queueMicrotask(() => void refresh())
    }
  })

  const activeRequest = () => requests()[0] ?? null

  // Close expired ACP elicitation requests promptly without sending a duplicate respond call.
  effect(() => {
    const req = activeRequest()
    if (!req?.expiresAt || !Number.isFinite(req.expiresAt)) return
    const delayMs = req.expiresAt - Date.now()
    const onExpired = () => {
      submittedIds.add(req.requestId)
      requests.update((list) => list.filter((entry) => entry.requestId !== req.requestId))
      pruneRequestState(req.requestId)
      void refresh()
    }
    if (delayMs <= 0) {
      queueMicrotask(onExpired)
      return
    }
    const timer = setTimeout(onExpired, Math.min(delayMs, 2_147_483_647))
    return () => clearTimeout(timer)
  })

  const getFieldValue = (requestId: string, fieldName: string): unknown =>
    valuesById()[requestId]?.[fieldName]

  const setFieldValue = (requestId: string, fieldName: string, value: unknown) => {
    valuesById.update((map) => {
      const current = { ...map[requestId] }
      if (value === undefined) {
        delete current[fieldName]
      } else {
        current[fieldName] = value
      }
      return { ...map, [requestId]: current }
    })
    fieldErrorsById.update((map) => {
      const errs = map[requestId]
      if (!errs || !(fieldName in errs)) return map
      const nextErrs = { ...errs }
      delete nextErrs[fieldName]
      return { ...map, [requestId]: nextErrs }
    })
    submitErrorById.update((map) => {
      if (!(requestId in map)) return map
      const next = { ...map }
      delete next[requestId]
      return next
    })
  }

  const toggleMultiOption = (
    requestId: string,
    fieldName: string,
    optionValue: string,
    on: boolean
  ) => {
    const existing = getFieldValue(requestId, fieldName)
    const set = new Set(Array.isArray(existing) ? (existing as string[]) : [])
    if (on) set.add(optionValue)
    else set.delete(optionValue)
    setFieldValue(requestId, fieldName, Array.from(set))
  }

  const respond = async (req: AcpElicitationView, action: AcpElicitationDecision['action']) => {
    if (busyIds()[req.requestId] || submittedIds.has(req.requestId)) return
    if (req.expiresAt !== undefined && req.expiresAt <= Date.now()) {
      submittedIds.add(req.requestId)
      requests.update((list) => list.filter((entry) => entry.requestId !== req.requestId))
      pruneRequestState(req.requestId)
      return
    }

    let content: Record<string, AcpElicitationValue> | undefined
    if (action === 'accept' && req.mode === 'form') {
      const validated = validateAcpElicitationForm(req, valuesById()[req.requestId] ?? {})
      fieldErrorsById.update((map) => ({ ...map, [req.requestId]: validated.errors }))
      if (!validated.content) {
        return
      }
      content = validated.content
    }

    busyIds.update((map) => ({ ...map, [req.requestId]: true }))
    submitErrorById.update((map) => {
      if (!(req.requestId in map)) return map
      const next = { ...map }
      delete next[req.requestId]
      return next
    })

    try {
      if (coreStatus().state === 'ready') {
        await createAcpExtensionsClient().respond({
          requestId: req.requestId,
          action,
          ...(action === 'accept' && content !== undefined ? { content } : {})
        })
      }
      const staysOpenForExternal = action === 'accept' && req.mode === 'url'
      if (!staysOpenForExternal) {
        submittedIds.add(req.requestId)
        requests.update((list) => list.filter((entry) => entry.requestId !== req.requestId))
        pruneRequestState(req.requestId)
      }
      await refresh()
    } catch (error) {
      submitErrorById.update((map) => ({
        ...map,
        [req.requestId]:
          error instanceof Error ? error.message : tr('chat.acpExtensions.answerFailed')
      }))
    } finally {
      busyIds.update((map) => {
        if (!(req.requestId in map)) return map
        const next = { ...map }
        delete next[req.requestId]
        return next
      })
    }
  }

  return (
    <If when={activeRequest()}>
      {(req) => {
        const isBusy = () => Boolean(busyIds()[req().requestId])
        const orderedFields = () => orderFields(req().fields)
        const currentValues = () => valuesById()[req().requestId] ?? {}
        const currentFieldErrors = () => fieldErrorsById()[req().requestId] ?? {}
        const currentSubmitError = () => submitErrorById()[req().requestId] ?? null

        return (
          <Dialog
            open
            width={560}
            testID="acp-elicitation-dialog"
            title={tr('chat.acpExtensions.inputTitle', { agent: req().agentName })}
            description={req().message}
            onClose={() => {
              if (!isBusy()) {
                void respond(req(), 'cancel')
              }
            }}
            footer={
              <View class="flex-row items-center gap-2">
                <If when={req().status === 'pending'}>
                  <Button
                    testID="acp-elicitation-cancel-btn"
                    variant="ghost"
                    label={tr('common.cancel')}
                    disabled={isBusy()}
                    onPress={() => void respond(req(), 'cancel')}
                  />
                  <Button
                    testID="acp-elicitation-decline-btn"
                    variant="outline"
                    label={tr('mcp.elicitation.decline')}
                    disabled={isBusy()}
                    onPress={() => void respond(req(), 'decline')}
                  />
                  <Button
                    testID="acp-elicitation-accept-btn"
                    variant="primary"
                    label={tr('mcp.elicitation.accept')}
                    loading={isBusy()}
                    onPress={() => void respond(req(), 'accept')}
                  />
                </If>
                <If when={req().status !== 'pending'}>
                  <Button
                    variant="outline"
                    label={tr('common.close')}
                    disabled={isBusy()}
                    onPress={() => void respond(req(), 'cancel')}
                  />
                </If>
              </View>
            }
          >
            <View class="gap-3">
              <View class="flex-row items-center flex-wrap gap-2">
                <Badge label={`ACP · ${req().agentName}`} variant="info" />
                <If when={Boolean(formatExpiry(req().expiresAt))}>
                  <Text class="text-xs text-muted-foreground">
                    {tr('chat.acpExtensions.expires', { time: formatExpiry(req().expiresAt) })}
                  </Text>
                </If>
                <If when={requests().length > 1}>
                  <Badge label={`1 / ${requests().length}`} variant="secondary" />
                </If>
              </View>

              <If when={req().status !== 'pending'}>
                <Text class="text-sm text-foreground">
                  {req().status === 'completed'
                    ? tr('chat.acpExtensions.externalComplete')
                    : tr('chat.acpExtensions.waitingExternal')}
                </Text>
              </If>

              <If when={req().status === 'pending' && req().mode === 'form'}>
                <Scroll style={{ maxHeight: 340 }}>
                  <View class="gap-3 pr-1">
                    <Each of={orderedFields()}>
                      {(field) => {
                        const disabled = () =>
                          isBusy() ||
                          isFieldReplacedByCustom(field(), req().fields, currentValues())
                        const errCode = () => currentFieldErrors()[field().name]
                        const indentClass = () =>
                          field().noteFor || field().customAnswerFor ? 'pl-4 gap-1.5' : 'gap-1.5'

                        return (
                          <View class={indentClass()}>
                            <Text class="text-xs font-medium text-foreground">
                              {field().title}
                              {field().required ? ' *' : ''}
                            </Text>
                            <If when={Boolean(field().description)}>
                              <Text class="text-xs text-muted-foreground">
                                {field().description}
                              </Text>
                            </If>
                            <If when={Boolean(field().preview)}>
                              <View class="rounded-md border border-border bg-muted/40 p-2">
                                <Text class="text-xs font-mono text-foreground">
                                  {field().preview}
                                </Text>
                              </View>
                            </If>

                            <If when={field().type === 'boolean'}>
                              <Checkbox
                                checked={Boolean(currentValues()[field().name])}
                                disabled={disabled()}
                                label={field().title}
                                onChange={(checked) =>
                                  setFieldValue(req().requestId, field().name, checked)
                                }
                              />
                            </If>

                            <If
                              when={
                                field().type === 'single-select' && Boolean(field().options?.length)
                              }
                            >
                              <RadioGroup
                                value={String(currentValues()[field().name] ?? '')}
                                options={(field().options ?? []).map((opt) => ({
                                  value: opt.value,
                                  label: opt.title,
                                  description: opt.description,
                                  disabled: disabled()
                                }))}
                                onChange={(val) =>
                                  setFieldValue(req().requestId, field().name, val)
                                }
                              />
                            </If>

                            <If
                              when={
                                field().type === 'multi-select' && Boolean(field().options?.length)
                              }
                            >
                              <View class="gap-2">
                                <Each of={field().options ?? []}>
                                  {(opt) => {
                                    const checked = () => {
                                      const cur = currentValues()[field().name]
                                      return Array.isArray(cur) && cur.includes(opt().value)
                                    }
                                    return (
                                      <View class="gap-1">
                                        <Checkbox
                                          checked={checked()}
                                          disabled={disabled()}
                                          label={opt().title}
                                          onChange={(on) =>
                                            toggleMultiOption(
                                              req().requestId,
                                              field().name,
                                              opt().value,
                                              on
                                            )
                                          }
                                        />
                                        <If when={Boolean(opt().description)}>
                                          <Text class="text-xs text-muted-foreground pl-6">
                                            {opt().description}
                                          </Text>
                                        </If>
                                        <If when={Boolean(opt().preview)}>
                                          <View class="ml-6 rounded border border-border bg-muted/40 p-2">
                                            <Text class="text-xs font-mono text-foreground">
                                              {opt().preview}
                                            </Text>
                                          </View>
                                        </If>
                                      </View>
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
                                value={
                                  currentValues()[field().name] === undefined
                                    ? ''
                                    : String(currentValues()[field().name])
                                }
                                masked={Boolean(field().secret && field().type === 'string')}
                                readonly={disabled()}
                                maxLength={field().maxLength}
                                placeholder={
                                  field().format === 'date'
                                    ? 'YYYY-MM-DD'
                                    : field().format === 'email'
                                      ? 'name@example.com'
                                      : field().format === 'uri'
                                        ? 'https://...'
                                        : undefined
                                }
                                onChange={(val) =>
                                  setFieldValue(
                                    req().requestId,
                                    field().name,
                                    val === '' ? undefined : val
                                  )
                                }
                              />
                            </If>

                            <If when={Boolean(errCode())}>
                              <Text class="text-xs text-destructive">
                                {tr(`mcp.elicitation.error.${errCode()}`)}
                              </Text>
                            </If>
                          </View>
                        )
                      }}
                    </Each>
                    <If when={orderedFields().length === 0}>
                      <Text class="text-xs text-muted-foreground">
                        {tr('mcp.elicitation.noFields')}
                      </Text>
                    </If>
                  </View>
                </Scroll>
              </If>

              <If when={req().status === 'pending' && req().mode === 'url' && Boolean(req().url)}>
                <View class="gap-2 rounded-md border border-border bg-muted/40 p-3">
                  <If when={Boolean(formatHost(req().url))}>
                    <Text class="text-xs font-medium text-foreground">{formatHost(req().url)}</Text>
                  </If>
                  <Text class="text-xs font-mono text-muted-foreground">{req().url}</Text>
                  <View class="flex-row">
                    <Button
                      variant="outline"
                      size="sm"
                      icon="external-link"
                      label={tr('mcp.elicitation.openLink')}
                      onPress={() => {
                        const target = req().url
                        if (!target) return
                        void openUrl(target).catch(() => {
                          submitErrorById.update((map) => ({
                            ...map,
                            [req().requestId]: tr('chat.acpExtensions.answerFailed')
                          }))
                        })
                      }}
                    />
                  </View>
                </View>
              </If>

              <If when={Boolean(currentSubmitError())}>
                <InlineError message={currentSubmitError()!} />
              </If>
            </View>
          </Dialog>
        )
      }}
    </If>
  )
}
