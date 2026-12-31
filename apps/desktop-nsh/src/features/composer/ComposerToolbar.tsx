import {
  cleanup,
  computed,
  effect,
  Scroll,
  signal,
  Text,
  token,
  View,
  WebView,
  type InputRef,
  type ViewRef
} from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { currentWindow, windowState, type WindowRef } from 'nsh/desktop'
import { registerSandboxHtmlView, SandboxServer } from '../../api'
import { isActiveStreaming, stopActiveGeneration } from '../../stores/chatStreamStore'
import {
  acpAuthChallenge,
  acpConfigError,
  acpConfigLoading,
  acpConfigOptions,
  activeModelCapabilities,
  canDisableThinkingBudget,
  catalogLoaded,
  enabledProviderGroups,
  ensureAcpComposerState,
  maxTokensSetting,
  minimumOutputTokensForThinking,
  permissionMode,
  selectedModelId,
  selectedModelInfo,
  selectedProviderId,
  setAcpComposerOption,
  setActivePermissionMode,
  setActiveSessionModel,
  systemPromptSetting,
  temperatureSetting,
  thinkingBudgetSetting,
  thinkingEffort,
  updateActiveGenerationSettings,
  type PermissionModeOption,
  type ThinkingEffortOption
} from '../../stores/modelCatalogStore'
import { nativeMaterialEnabled, nativeSubtlePillStyle, openSettingsSection } from '../../stores/app'
import {
  agents,
  defaultChatWorkspacePath,
  selectedAgent,
  selectedProjectPath
} from '../../stores/projectStore'
import { activeSession, activeSessionId } from '../../stores/sessionStore'
import {
  Badge,
  Button,
  DropdownMenu,
  Icon,
  InlineError,
  Input,
  Popover,
  ProviderIcon,
  pushToast,
  Skeleton,
  Slider,
  Spinner,
  TextArea,
  tr
} from '../../ui'
import type { PopoverPositionEvent } from '../../ui/Popover'
import { createVoiceInput } from './voiceInput'
import { ComposerToolsConfigSection } from './ComposerToolsConfigSection'

export interface ComposerToolbarProps {
  canSend: boolean
  onAttachFile: () => void
  onInsertVoiceTranscript?: (text: string) => void
  onSend: () => void
}

const ALL_EFFORT_OPTIONS: Array<{
  value: ThinkingEffortOption
  labelKey: string
}> = [
  { value: 'off', labelKey: 'settings.model.modelConfig.reasoningEffort.options.none' },
  { value: 'minimal', labelKey: 'settings.model.modelConfig.reasoningEffort.options.minimal' },
  { value: 'low', labelKey: 'settings.model.modelConfig.reasoningEffort.options.low' },
  { value: 'medium', labelKey: 'settings.model.modelConfig.reasoningEffort.options.medium' },
  { value: 'high', labelKey: 'settings.model.modelConfig.reasoningEffort.options.high' },
  { value: 'xhigh', labelKey: 'settings.model.modelConfig.reasoningEffort.options.xhigh' },
  { value: 'max', labelKey: 'settings.model.modelConfig.reasoningEffort.options.max' }
]

function voiceRecorderHtml(recordingId: number) {
  const labels = JSON.stringify({
    start: tr('chat.input.voiceInput'),
    cancel: tr('common.cancel'),
    stop: tr('chat.input.voiceInputStop'),
    cancelled: tr('chat.toolCall.subagents.status.cancelled'),
    unsupported: tr('chat.input.voiceRecognitionUnsupportedTitle'),
    denied: tr('chat.input.voiceRecognitionPermissionDeniedTitle'),
    loading: tr('common.loading'),
    recording: tr('chat.input.recording')
  }).replaceAll('<', '\\u003c')
  return `<!doctype html><html><head><meta charset="utf-8"><style>
body{margin:0;padding:12px;font-family:system-ui,-apple-system,sans-serif;font-size:12px;background:transparent;color:#333;display:flex;flex-direction:column;gap:8px}
button{padding:6px 12px;border-radius:6px;border:1px solid #d4d4d8;background:#fff;cursor:pointer;font-size:12px}
button.primary{background:#18181b;color:#fff;border-color:#18181b}
button.danger{background:#dc2626;color:#fff;border-color:#dc2626}
.row{display:flex;gap:8px;align-items:center}
#status{color:#71717a;font-size:11px}
</style></head><body>
<div class="row">
  <button id="rec" class="primary"></button>
  <button id="cancel" style="display:none"></button>
</div>
<div id="status"></div>
<script>
let recorder=null,chunks=[],stream=null,cancelled=false;
const recBtn=document.getElementById('rec');
const cancelBtn=document.getElementById('cancel');
const statusEl=document.getElementById('status');
const labels=${labels};
recBtn.textContent=labels.start;
cancelBtn.textContent=labels.cancel;
function post(obj){try{window.nsh&&window.nsh.postMessage(JSON.stringify({...obj,recordingId:${recordingId}}))}catch{}}
function releaseStream(){stream?.getTracks().forEach(t=>t.stop());stream=null;}
window.addEventListener('pagehide',()=>{cancelled=true;releaseStream()});
recBtn.onclick=async()=>{
  if(recorder&&recorder.state==='recording'){recBtn.disabled=true;recorder.stop();return;}
  if(!navigator.mediaDevices||!navigator.mediaDevices.getUserMedia){
    statusEl.textContent=labels.unsupported;
    post({type:'error',code:'unsupported',message:labels.unsupported});
    return;
  }
  try{
    recBtn.disabled=true;cancelled=false;chunks=[];
    post({type:'capturing'});
    stream=await navigator.mediaDevices.getUserMedia({audio:true});
    if(cancelled){releaseStream();return;}
    const mime=MediaRecorder.isTypeSupported('audio/webm')?'audio/webm':'audio/mp4';
    recorder=new MediaRecorder(stream,{mimeType:mime});
    recorder.ondataavailable=e=>{if(e.data&&e.data.size>0)chunks.push(e.data)};
    recorder.onerror=()=>{
      cancelled=true;releaseStream();
      post({type:'error',code:'audio-capture'});
    };
    recorder.onstop=async()=>{
      releaseStream();
      recBtn.textContent=labels.start;recBtn.className='primary';cancelBtn.style.display='none';
      if(cancelled||chunks.length===0){
        recBtn.disabled=false;statusEl.textContent=labels.cancelled;
        if(!cancelled)post({type:'error',code:'audio-capture'});
        return;
      }
      recBtn.disabled=true;statusEl.textContent=labels.loading;
      try{
        const blob=new Blob(chunks,{type:mime});
        const buf=await blob.arrayBuffer();
        const bytes=new Uint8Array(buf);let bin='';
        for(let i=0;i<bytes.length;i+=32768)bin+=String.fromCharCode(...bytes.subarray(i,i+32768));
        if(!cancelled)post({type:'audio',mimeType:mime,base64:btoa(bin),filename:mime.includes('webm')?'voice.webm':'voice.m4a'});
      }catch{
        recBtn.disabled=false;statusEl.textContent='';
        post({type:'error',code:'audio-capture'});
      }
    };
    recorder.start();recBtn.disabled=false;
    recBtn.textContent=labels.stop;recBtn.className='danger';cancelBtn.style.display='inline-block';
    statusEl.textContent=labels.recording;
  }catch(err){
    releaseStream();recBtn.disabled=false;
    const name=(err&&err.name)||'error';
    statusEl.textContent=labels.denied;
    post({type:'error',code:name==='NotAllowedError'?'not-allowed':'audio-capture',message:String(err&&err.message||name)});
  }
};
cancelBtn.onclick=()=>{cancelled=true;if(recorder&&recorder.state==='recording')recorder.stop();post({type:'cancelled'});};
</script></body></html>`
}

const POPOVER_EDGE_MARGIN = 8
const CONFIG_POPOVER_MIN_SCROLL = 100
const CONFIG_POPOVER_MAX_SCROLL = 420
const CONFIG_POPOVER_CHROME = 64
const MODEL_POPOVER_MIN_SCROLL = 100
const MODEL_POPOVER_MAX_SCROLL = 240
const MODEL_POPOVER_CHROME = 64

export function ComposerToolbar(props: ComposerToolbarProps) {
  let hostWindow: WindowRef | null = null
  try {
    hostWindow = currentWindow()
  } catch {
    hostWindow = null
  }

  const getKnownWindowHeight = (): number | null => {
    try {
      const h =
        hostWindow?.state()?.contentBounds.size.height ?? windowState()?.contentBounds.size.height
      if (typeof h === 'number' && Number.isFinite(h) && h > 0) {
        return h
      }
    } catch {
      // ignore outside desktop window context
    }
    return null
  }

  const getWindowHeight = (): number => getKnownWindowHeight() ?? 600

  const computeInitialConfigScrollMax = (): number => {
    const winH = getWindowHeight()
    return Math.min(CONFIG_POPOVER_MAX_SCROLL, Math.max(120, Math.floor(winH * 0.42) - 56))
  }

  const computeInitialModelScrollMax = (): number => {
    const winH = getWindowHeight()
    return Math.min(
      MODEL_POPOVER_MAX_SCROLL,
      Math.max(MODEL_POPOVER_MIN_SCROLL, Math.floor(winH * 0.42) - 60)
    )
  }

  const computeNextPopoverScrollMax = (
    ev: PopoverPositionEvent,
    current: number,
    opts: { min: number; max: number; chrome: number }
  ): number => {
    // Ignore degenerate initial pre-layout frames so popovers do not overshoot before children lay out.
    if (ev.bounds.size.width < 40 || ev.bounds.size.height < 40) {
      return current
    }
    const availH =
      typeof ev.available?.height === 'number' &&
      Number.isFinite(ev.available.height) &&
      ev.available.height > 0
        ? ev.available.height
        : null
    const winH = getKnownWindowHeight()
    const top = ev.bounds.origin.y
    const height = ev.bounds.size.height
    const bottom = top + height

    const topOverflow = Math.max(0, POPOVER_EDGE_MARGIN - top)
    const bottomOverflow = winH !== null ? Math.max(0, bottom - (winH - POPOVER_EDGE_MARGIN)) : 0
    const availOverflow = availH !== null ? Math.max(0, height - availH) : 0
    const overflow = Math.max(topOverflow + bottomOverflow, availOverflow)

    const maxFromAvail = availH !== null ? Math.floor(availH - opts.chrome) : opts.max
    const maxFromWindow =
      winH !== null ? Math.floor(winH - POPOVER_EDGE_MARGIN * 2 - opts.chrome) : opts.max
    const baseTarget = Math.max(opts.min, Math.min(opts.max, maxFromAvail, maxFromWindow))

    if (overflow > 0) {
      const shrunk = current - Math.ceil(overflow) - 4
      return Math.max(opts.min, Math.min(current, baseTarget, shrunk))
    }

    if (baseTarget <= current) {
      return baseTarget
    }

    // Growing: bound by actual measured headroom so enlarged fonts never overshoot.
    const availHeadroom = availH !== null ? Math.floor(availH - height) - 4 : opts.max
    let windowHeadroom = opts.max
    if (ev.placement === 'top') {
      windowHeadroom = Math.floor(top - POPOVER_EDGE_MARGIN) - 4
    } else if (ev.placement === 'bottom' && winH !== null) {
      windowHeadroom = Math.floor(winH - POPOVER_EDGE_MARGIN - bottom) - 4
    } else if (winH !== null) {
      windowHeadroom = Math.floor(winH - POPOVER_EDGE_MARGIN * 2 - height) - 4
    }
    const safeHeadroom = Math.max(0, Math.min(availHeadroom, windowHeadroom))
    const next = Math.min(baseTarget, current + safeHeadroom)
    return Math.max(opts.min, Math.min(opts.max, next))
  }

  const modelPopoverOpen = signal(false)
  const modelSearch = signal('')
  const modelScrollMaxHeight = signal(computeInitialModelScrollMax())
  const hoveredModelKey = signal<string | null>(null)
  const thinkPopoverOpen = signal(false)
  const hoveredThinkingId = signal<string | null>(null)
  const configOpen = signal(false)
  const configScrollMaxHeight = signal(computeInitialConfigScrollMax())
  const voice = createVoiceInput((text) => props.onInsertVoiceTranscript?.(text))
  const openAcpOptionId = signal<string | null>(null)
  const hoveredAcpChoice = signal<string | null>(null)
  let modelSearchRef: InputRef | null = null
  let selectedModelRef: ViewRef | null = null
  const thinkingOptionRefs = new Map<string, ViewRef>()
  const acpOptionRefs = new Map<string, ViewRef>()

  // Re-clamp open popovers immediately when the window shrinks so they stay above the composer.
  let lastWindowHeight = getKnownWindowHeight()
  effect(() => {
    const winH = getKnownWindowHeight()
    if (winH === null || winH === lastWindowHeight) return
    const shrunk = lastWindowHeight !== null && winH < lastWindowHeight
    lastWindowHeight = winH
    const isConfigOpen = configOpen()
    const isModelOpen = modelPopoverOpen()
    if (!isConfigOpen && !isModelOpen) return
    queueMicrotask(() => {
      if (configOpen()) {
        const safeCap = computeInitialConfigScrollMax()
        if (shrunk || configScrollMaxHeight() > Math.max(CONFIG_POPOVER_MIN_SCROLL, winH - 80)) {
          configScrollMaxHeight.set(Math.min(configScrollMaxHeight(), safeCap))
        }
      }
      if (modelPopoverOpen()) {
        const safeCap = computeInitialModelScrollMax()
        if (shrunk || modelScrollMaxHeight() > Math.max(MODEL_POPOVER_MIN_SCROLL, winH - 80)) {
          modelScrollMaxHeight.set(Math.min(modelScrollMaxHeight(), safeCap))
        }
      }
    })
  })

  const currentAgent = () => {
    const sess = activeSession()
    if (sess?.agentId) {
      return agents().find((a) => a.id === sess.agentId) ?? selectedAgent()
    }
    return selectedAgent()
  }

  const isAcpAgent = () => currentAgent().type === 'acp'

  const filteredGroups = () => {
    const q = modelSearch().trim().toLowerCase()
    const groups = enabledProviderGroups()
    if (!q) return groups
    return groups
      .map((g) => ({
        ...g,
        models: g.models.filter(
          (m) =>
            m.name.toLowerCase().includes(q) ||
            m.id.toLowerCase().includes(q) ||
            g.name.toLowerCase().includes(q)
        )
      }))
      .filter((g) => g.models.length > 0)
  }

  const allowedEffortOptions = () => {
    const allowed = activeModelCapabilities().effortOptions
    if (allowed.length === 0) return []
    return ALL_EFFORT_OPTIONS.filter((opt) => allowed.includes(opt.value))
  }

  const thinkingBudgetSliderSpec = () => {
    const caps = activeModelCapabilities()
    const range = caps.thinkingBudgetRange
    const min = typeof range.min === 'number' && range.min > 0 ? Math.floor(range.min) : 1024
    const maxCap = Math.max(min, Math.min(32768, Math.floor(caps.maxTokensLimit)))
    const max = typeof range.max === 'number' && range.max >= min ? Math.floor(range.max) : maxCap
    const step = min < 1024 ? 256 : 512
    const current = thinkingBudgetSetting()
    const fallback =
      typeof range.default === 'number' && range.default > 0
        ? range.default
        : Math.min(max, Math.max(min, 4096))
    const value =
      typeof current === 'number' && current > 0
        ? Math.max(min, Math.min(max, current))
        : Math.max(min, Math.min(max, fallback))
    return {
      min,
      max,
      step,
      value,
      supportsAuto: range.auto === -1,
      canDisable: canDisableThinkingBudget(caps)
    }
  }

  const showThinkingButton = () => {
    const caps = activeModelCapabilities()
    return (
      caps.supportsReasoning &&
      (allowedEffortOptions().length > 0 ||
        caps.supportsThinkingBudget ||
        caps.reasoningMode === 'fixed')
    )
  }

  const isThinkingActive = () => {
    const caps = activeModelCapabilities()
    if (!caps.supportsReasoning) return false
    if (allowedEffortOptions().length > 0) return thinkingEffort() !== 'off'
    if (caps.supportsThinkingBudget) {
      const b = thinkingBudgetSetting()
      return b === -1 || (typeof b === 'number' && b > 0)
    }
    return caps.reasoningMode === 'fixed'
  }

  const maxTokensSliderSpec = () => {
    const caps = activeModelCapabilities()
    const limit = Math.max(1, Math.floor(caps.maxTokensLimit))
    const step =
      limit >= 1024 && limit % 512 === 0
        ? 512
        : limit >= 128 && limit % 64 === 0
          ? 64
          : limit >= 64 && limit % 32 === 0
            ? 32
            : limit >= 32 && limit % 16 === 0
              ? 16
              : limit >= 16 && limit % 8 === 0
                ? 8
                : 1
    const required = minimumOutputTokensForThinking()
    const min = Math.min(limit, Math.max(required, limit >= 1024 ? 512 : step))
    const value = Math.max(min, Math.min(limit, maxTokensSetting()))
    return { min, max: limit, step, value, required }
  }

  const handleSelectModel = (providerId: string, modelId: string) => {
    modelPopoverOpen.set(false)
    modelSearch.set('')
    void setActiveSessionModel(activeSessionId(), providerId, modelId)
  }

  const handleSelectEffort = (value: ThinkingEffortOption) => {
    thinkPopoverOpen.set(false)
    const mapped = value === 'off' ? 'none' : value
    void updateActiveGenerationSettings(
      activeSessionId(),
      { reasoningEffort: mapped },
      { refreshCapabilities: true }
    )
  }

  const handleSelectThinkingBudget = (budget: number, closePopover = false) => {
    if (closePopover) {
      thinkPopoverOpen.set(false)
    }
    void updateActiveGenerationSettings(
      activeSessionId(),
      { thinkingBudget: budget },
      { refreshCapabilities: true }
    )
  }

  const handleSelectPermissionMode = (mode: PermissionModeOption) => {
    void setActivePermissionMode(mode, activeSessionId())
  }

  const permissionModeLabel = () => {
    const mode = permissionMode()
    if (mode === 'default') return tr('chat.permissionMode.default')
    if (mode === 'auto_approve') return tr('chat.permissionMode.autoApprove')
    return tr('chat.permissionMode.fullAccess')
  }

  const selectedThinkingOptionId = () => {
    if (allowedEffortOptions().length > 0) return thinkingEffort()
    if (activeModelCapabilities().supportsThinkingBudget) {
      const budget = thinkingBudgetSetting()
      if (budget === 0 || budget === null) return 'budget-off'
      if (budget === -1) return 'budget-auto'
    }
    return null
  }

  const effectiveThinkingHighlightId = () => hoveredThinkingId() ?? selectedThinkingOptionId()

  const effectiveModelHighlightKey = () =>
    hoveredModelKey() ?? `${selectedProviderId()}:${selectedModelId()}`

  const permissionModeIconFor = (mode: PermissionModeOption) => {
    if (mode === 'full_access') return 'shield-alert' as const
    if (mode === 'auto_approve') return 'shield-check' as const
    return 'shield' as const
  }

  const permissionModeIconColorFor = (mode: PermissionModeOption) => {
    if (mode === 'full_access') return token('warning')
    if (mode === 'auto_approve') return token('foreground')
    return token('muted-foreground')
  }

  const permissionModeIcon = () => permissionModeIconFor(permissionMode())

  const permissionModeIconColor = () => permissionModeIconColorFor(permissionMode())

  const voiceViewId = `composer-voice-${Math.random().toString(36).slice(2)}`
  let recorderRegistered = false
  const releaseRecorder = () => {
    if (!recorderRegistered) return
    recorderRegistered = false
    try {
      SandboxServer.unregisterView(voiceViewId)
    } catch {
      // The sandbox may have shut down with the window.
    }
  }
  cleanup(releaseRecorder)
  effect(() => {
    if (!voice.recordingId()) releaseRecorder()
  })
  // Each registration replaces the token. Share one URL across all WebView bindings.
  const voiceSandboxInfo = computed(() => {
    const recordingId = voice.recordingId()
    if (!recordingId) return null
    const registered = registerSandboxHtmlView(
      voiceViewId,
      voiceRecorderHtml(recordingId),
      "default-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
    )
    recorderRegistered = Boolean(registered)
    return registered
  })

  const modelTriggerLabel = () => {
    if (!catalogLoaded()) return tr('common.loading')
    return selectedModelInfo()?.name ?? tr('chat.modelPicker.empty')
  }

  return (
    <View class="flex-row items-center justify-between gap-2 px-2.5 pb-2.5 pt-1">
      <View class="flex-row items-center gap-1 flex-1 min-w-0 flex-wrap">
        <BaseButton
          testID="composer-attach-btn"
          accessibilityLabel={tr('chat.input.attach')}
          onPress={props.onAttachFile}
          class={
            nativeMaterialEnabled()
              ? 'h-7 w-7 rounded-full items-center justify-center transition-colors duration-150 hover:bg-accent'
              : 'h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent'
          }
          style={
            nativeMaterialEnabled()
              ? nativeSubtlePillStyle(999)
              : { borderCurve: 'continuous' as const }
          }
        >
          <Icon name="plus" size={16} color={token('muted-foreground')} />
        </BaseButton>

        {/* ACP Agent negotiated controls (E01) */}
        <If when={isAcpAgent()}>
          <View testID="composer-acp-controls" class="flex-row items-center gap-1.5 flex-wrap">
            <Badge label={currentAgent().name} variant="secondary" />
            <If when={acpConfigLoading()}>
              <View class="flex-row items-center gap-1 px-1.5">
                <Spinner size={12} color={token('muted-foreground')} />
                <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
              </View>
            </If>
            <If when={Boolean(acpAuthChallenge())}>
              <BaseButton
                testID="composer-acp-auth-btn"
                onPress={() => openSettingsSection('acp')}
                class="h-6 px-2 rounded-md border border-warning/50 bg-warning-bg flex-row items-center gap-1"
              >
                <Icon name="shield-alert" size={12} color={token('warning')} />
                <Text class="text-xs text-foreground">
                  {tr('settings.acp.auth.status.required')}
                </Text>
              </BaseButton>
            </If>
            <If when={Boolean(acpConfigError())}>
              <BaseButton
                testID="composer-acp-retry-btn"
                onPress={() =>
                  void ensureAcpComposerState({
                    agentId: currentAgent().id,
                    projectDir:
                      activeSession()?.projectDir ??
                      selectedProjectPath() ??
                      defaultChatWorkspacePath() ??
                      null,
                    sessionId: activeSessionId()
                  })
                }
                class="h-6 px-2 rounded-md border border-destructive/40 bg-destructive/10 flex-row items-center gap-1"
              >
                <Icon name="circle-alert" size={12} color={token('destructive')} />
                <Text class="text-xs text-destructive">{tr('common.retry')} ACP</Text>
              </BaseButton>
            </If>
            <Each of={acpConfigOptions()}>
              {(opt) => {
                const displayVal = () => {
                  const raw = opt().currentValue
                  if (typeof raw === 'boolean') return raw ? 'On' : 'Off'
                  const match = opt().options?.find((entry) => entry.value === raw)
                  return match?.label || String(raw)
                }
                return (
                  <Popover
                    open={openAcpOptionId() === opt().id}
                    placement="top"
                    align="start"
                    onOpenChange={(open) => {
                      hoveredAcpChoice.set(null)
                      if (!open) acpOptionRefs.clear()
                      openAcpOptionId.set(open ? opt().id : null)
                    }}
                    onOpen={() => {
                      const selRef = acpOptionRefs.get(`${opt().id}:${String(opt().currentValue)}`)
                      selRef?.reveal({ vertical: 'nearest', animated: false })
                      selRef?.focus()
                    }}
                    trigger={
                      <View
                        testID={`acp-option-trigger-${opt().id}`}
                        class={
                          nativeMaterialEnabled()
                            ? 'h-7 px-2.5 rounded-full flex-row items-center gap-1 hover:bg-accent'
                            : 'h-7 px-2 rounded-md flex-row items-center gap-1 hover:bg-accent'
                        }
                        style={
                          nativeMaterialEnabled()
                            ? nativeSubtlePillStyle(999)
                            : { borderCurve: 'continuous' as const }
                        }
                      >
                        <Text
                          class="text-xs font-medium text-muted-foreground truncate"
                          style={{ maxWidth: 160 }}
                        >
                          {displayVal()}
                        </Text>
                        <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
                      </View>
                    }
                  >
                    <View class="w-64 gap-1" onMouseLeave={() => hoveredAcpChoice.set(null)}>
                      <Text class="px-2 py-1 text-xs font-semibold text-muted-foreground">
                        {opt().label}
                      </Text>
                      <If when={opt().type === 'boolean'}>
                        <BaseButton
                          onPress={() => {
                            openAcpOptionId.set(null)
                            void setAcpComposerOption(
                              activeSessionId(),
                              opt().id,
                              !opt().currentValue
                            )
                          }}
                          class="w-full flex-row items-center justify-between px-2 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent"
                        >
                          <Text class="text-xs text-popover-foreground">
                            {opt().currentValue ? 'Disable' : 'Enable'}
                          </Text>
                        </BaseButton>
                      </If>
                      <If when={opt().type === 'select'}>
                        <Scroll style={{ maxHeight: 220 }}>
                          <Each of={opt().options ?? []}>
                            {(choice) => {
                              const isSelected = () => String(opt().currentValue) === choice().value
                              const choiceKey = () => `${opt().id}:${choice().value}`
                              const isHighlighted = () =>
                                (hoveredAcpChoice() ??
                                  `${opt().id}:${String(opt().currentValue)}`) === choiceKey()
                              return (
                                <BaseButton
                                  ref={(r) => {
                                    acpOptionRefs.set(choiceKey(), r)
                                  }}
                                  testID={`acp-option-${opt().id}-${choice().value}`}
                                  role="option"
                                  selected={isSelected()}
                                  onMouseEnter={() => hoveredAcpChoice.set(choiceKey())}
                                  onPress={() => {
                                    hoveredAcpChoice.set(null)
                                    acpOptionRefs.clear()
                                    openAcpOptionId.set(null)
                                    void setAcpComposerOption(
                                      activeSessionId(),
                                      opt().id,
                                      choice().value
                                    )
                                  }}
                                  class={
                                    isHighlighted()
                                      ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                                      : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent'
                                  }
                                >
                                  <Text class="text-xs text-popover-foreground flex-1 truncate">
                                    {choice().label || choice().value}
                                  </Text>
                                  <If when={isSelected()}>
                                    <Icon name="check" size={13} color={token('foreground')} />
                                  </If>
                                </BaseButton>
                              )
                            }}
                          </Each>
                        </Scroll>
                      </If>
                    </View>
                  </Popover>
                )
              }}
            </Each>
          </View>
        </If>

        {/* DeepChat LLM controls */}
        <If when={!isAcpAgent()}>
          <Popover
            open={modelPopoverOpen()}
            placement="top"
            align="start"
            onOpenChange={(open) => {
              hoveredModelKey.set(null)
              if (open) {
                modelSearch.set('')
                modelScrollMaxHeight.set(computeInitialModelScrollMax())
              }
              modelPopoverOpen.set(open)
              if (!open) {
                modelSearch.set('')
                modelSearchRef = null
                selectedModelRef = null
              }
            }}
            onOpen={() => {
              modelSearchRef?.focus()
              selectedModelRef?.reveal({ vertical: 'nearest', animated: false })
            }}
            onPosition={(ev) => {
              const current = modelScrollMaxHeight()
              const next = computeNextPopoverScrollMax(ev, current, {
                min: MODEL_POPOVER_MIN_SCROLL,
                max: MODEL_POPOVER_MAX_SCROLL,
                chrome: MODEL_POPOVER_CHROME
              })
              if (Math.abs(next - current) >= 2 || next < current) {
                modelScrollMaxHeight.set(next)
              }
            }}
            trigger={
              <View
                testID="composer-model-select"
                accessibilityLabel={modelTriggerLabel()}
                class={
                  nativeMaterialEnabled()
                    ? 'h-7 px-2.5 rounded-full flex-row items-center gap-1.5 transition-colors duration-150 hover:bg-accent'
                    : 'h-7 px-2 rounded-md flex-row items-center gap-1.5 transition-colors duration-150 hover:bg-accent'
                }
                style={
                  nativeMaterialEnabled()
                    ? nativeSubtlePillStyle(999)
                    : { borderCurve: 'continuous' as const }
                }
              >
                <If when={!catalogLoaded()}>
                  <View testID="composer-model-loading" class="flex-row items-center gap-1.5">
                    <Skeleton width={14} height={14} class="rounded-full" />
                    <Skeleton width={76} height={11} class="rounded-full" />
                  </View>
                </If>
                <If when={catalogLoaded()}>
                  <ProviderIcon
                    providerId={selectedProviderId()}
                    modelId={selectedModelId()}
                    size={14}
                  />
                  <Text
                    class="text-xs font-medium text-muted-foreground truncate"
                    style={{ maxWidth: 220 }}
                  >
                    {selectedModelInfo()?.name ?? tr('chat.modelPicker.empty')}
                  </Text>
                </If>
                <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
              </View>
            }
          >
            <View testID="composer-model-popover" class="w-72 gap-2">
              <Input
                testID="composer-model-search"
                inputRef={(r) => {
                  modelSearchRef = r
                }}
                value={modelSearch()}
                placeholder={tr('model.search.placeholder')}
                onChange={(v) => modelSearch.set(v)}
                onKeyDown={(ev) => {
                  if (ev.key === 'Escape') {
                    modelPopoverOpen.set(false)
                    modelSearch.set('')
                    modelSearchRef = null
                  }
                }}
              />
              <Scroll testID="composer-model-list" style={{ height: modelScrollMaxHeight() }}>
                <If when={!catalogLoaded()}>
                  <View class="py-2 px-2 gap-2">
                    <Skeleton width="42%" height={11} class="rounded-full" />
                    <Skeleton width="86%" height={24} class="rounded-md" />
                    <Skeleton width="74%" height={24} class="rounded-md" />
                    <Skeleton width="80%" height={24} class="rounded-md" />
                  </View>
                </If>
                <If when={catalogLoaded() && filteredGroups().length === 0}>
                  <View class="py-5 items-center">
                    <Text class="text-xs text-muted-foreground">
                      {tr('chat.modelPicker.empty')}
                    </Text>
                  </View>
                </If>
                <View onMouseLeave={() => hoveredModelKey.set(null)}>
                  <Each of={filteredGroups()}>
                    {(group) => (
                      <View class="mb-2 gap-0.5">
                        <View class="px-2 py-1 flex-row items-center gap-1.5">
                          <ProviderIcon providerId={group().id} size={13} />
                          <Text class="text-xs font-medium text-muted-foreground truncate flex-1">
                            {group().name}
                          </Text>
                        </View>
                        <Each of={group().models}>
                          {(model) => {
                            const modelKey = () => `${group().id}:${model().id}`
                            const isSelected = () =>
                              selectedProviderId() === group().id &&
                              selectedModelId() === model().id
                            const isHighlighted = () => effectiveModelHighlightKey() === modelKey()
                            return (
                              <BaseButton
                                ref={(r) => {
                                  if (isSelected()) selectedModelRef = r
                                }}
                                testID={`model-option-${group().id}-${model().id}`}
                                role="option"
                                selected={isSelected()}
                                onMouseEnter={() => hoveredModelKey.set(modelKey())}
                                onPress={() => handleSelectModel(group().id, model().id)}
                                class={
                                  isHighlighted()
                                    ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                                    : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent'
                                }
                              >
                                <Text class="text-xs font-medium text-popover-foreground flex-1 truncate">
                                  {model().name}
                                </Text>
                                <If when={isSelected()}>
                                  <Icon name="check" size={13} color={token('foreground')} />
                                </If>
                              </BaseButton>
                            )
                          }}
                        </Each>
                      </View>
                    )}
                  </Each>
                </View>
              </Scroll>
            </View>
          </Popover>

          <If when={showThinkingButton()}>
            <Popover
              open={thinkPopoverOpen()}
              placement="top"
              align="start"
              onOpenChange={(open) => {
                hoveredThinkingId.set(null)
                if (!open) thinkingOptionRefs.clear()
                thinkPopoverOpen.set(open)
              }}
              onOpen={() => {
                const selectedId = selectedThinkingOptionId()
                if (selectedId) {
                  thinkingOptionRefs.get(selectedId)?.focus()
                }
              }}
              trigger={
                <View
                  testID="composer-thinking-btn"
                  accessibilityLabel={
                    allowedEffortOptions().length > 0
                      ? tr('settings.model.modelConfig.reasoningEffort.label')
                      : tr('settings.model.modelConfig.thinkingBudget.label')
                  }
                  class={
                    !isThinkingActive()
                      ? nativeMaterialEnabled()
                        ? 'h-7 w-7 rounded-full items-center justify-center opacity-55 transition-colors duration-150 hover:bg-accent'
                        : 'h-7 w-7 rounded-md items-center justify-center opacity-50 transition-colors duration-150 hover:bg-accent'
                      : nativeMaterialEnabled()
                        ? 'h-7 w-7 rounded-full items-center justify-center transition-colors duration-150 hover:bg-accent'
                        : 'h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent'
                  }
                  style={
                    nativeMaterialEnabled()
                      ? nativeSubtlePillStyle(999)
                      : { borderCurve: 'continuous' as const }
                  }
                >
                  <Icon
                    name="brain"
                    size={15}
                    color={!isThinkingActive() ? token('muted-foreground') : token('foreground')}
                  />
                </View>
              }
            >
              <View
                testID="composer-thinking-popover"
                class="w-56 gap-1"
                onMouseLeave={() => hoveredThinkingId.set(null)}
              >
                <If when={allowedEffortOptions().length > 0}>
                  <Text class="px-2 py-1 text-xs font-semibold text-muted-foreground">
                    {tr('settings.model.modelConfig.reasoningEffort.label')}
                  </Text>
                  <Each of={allowedEffortOptions()}>
                    {(opt) => {
                      const isSelected = () => thinkingEffort() === opt().value
                      const isHighlighted = () => effectiveThinkingHighlightId() === opt().value
                      return (
                        <BaseButton
                          ref={(r) => {
                            thinkingOptionRefs.set(opt().value, r)
                          }}
                          testID={`thinking-option-${opt().value}`}
                          disabled={
                            opt().value !== 'off' &&
                            (activeModelCapabilities().thinkingBudgetRange
                              .minOutputTokensForEffort ?? 0) >
                              activeModelCapabilities().maxTokensLimit
                          }
                          role="option"
                          selected={isSelected()}
                          onMouseEnter={() => hoveredThinkingId.set(opt().value)}
                          onPress={() => handleSelectEffort(opt().value)}
                          class={
                            isHighlighted()
                              ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                              : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent'
                          }
                        >
                          <Text class="text-xs text-popover-foreground flex-1 truncate">
                            {tr(opt().labelKey)}
                          </Text>
                          <If when={isSelected()}>
                            <Icon name="check" size={13} color={token('foreground')} />
                          </If>
                        </BaseButton>
                      )
                    }}
                  </Each>
                </If>
                <If
                  when={
                    allowedEffortOptions().length === 0 &&
                    activeModelCapabilities().supportsThinkingBudget
                  }
                >
                  <Text class="px-2 py-1 text-xs font-semibold text-muted-foreground">
                    {tr('settings.model.modelConfig.thinkingBudget.label')}
                  </Text>
                  <If when={thinkingBudgetSliderSpec().canDisable}>
                    <BaseButton
                      ref={(r) => {
                        thinkingOptionRefs.set('budget-off', r)
                      }}
                      testID="thinking-budget-off"
                      role="option"
                      selected={thinkingBudgetSetting() === 0 || thinkingBudgetSetting() === null}
                      onMouseEnter={() => hoveredThinkingId.set('budget-off')}
                      onPress={() => handleSelectThinkingBudget(0, true)}
                      class={
                        effectiveThinkingHighlightId() === 'budget-off'
                          ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                          : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent'
                      }
                    >
                      <Text class="text-xs text-popover-foreground flex-1 truncate">
                        {tr('settings.model.modelConfig.reasoningEffort.options.none')}
                      </Text>
                      <If when={thinkingBudgetSetting() === 0 || thinkingBudgetSetting() === null}>
                        <Icon name="check" size={13} color={token('foreground')} />
                      </If>
                    </BaseButton>
                  </If>
                  <If when={thinkingBudgetSliderSpec().supportsAuto}>
                    <BaseButton
                      ref={(r) => {
                        thinkingOptionRefs.set('budget-auto', r)
                      }}
                      testID="thinking-budget-auto"
                      role="option"
                      selected={thinkingBudgetSetting() === -1}
                      onMouseEnter={() => hoveredThinkingId.set('budget-auto')}
                      onPress={() => handleSelectThinkingBudget(-1, true)}
                      class={
                        effectiveThinkingHighlightId() === 'budget-auto'
                          ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                          : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent'
                      }
                    >
                      <Text class="text-xs text-popover-foreground flex-1 truncate">
                        {tr('chat.attachments.auto')}
                      </Text>
                      <If when={thinkingBudgetSetting() === -1}>
                        <Icon name="check" size={13} color={token('foreground')} />
                      </If>
                    </BaseButton>
                  </If>
                  <View class="px-2 pt-1.5 pb-1">
                    <Slider
                      label={tr('settings.model.modelConfig.thinkingBudget.label')}
                      showValue
                      disabled={
                        (activeModelCapabilities().thinkingBudgetRange.minOutputTokens ?? 0) >
                        activeModelCapabilities().maxTokensLimit
                      }
                      value={thinkingBudgetSliderSpec().value}
                      min={thinkingBudgetSliderSpec().min}
                      max={thinkingBudgetSliderSpec().max}
                      step={thinkingBudgetSliderSpec().step}
                      onChange={(rawVal) => {
                        const spec = thinkingBudgetSliderSpec()
                        const clamped = Math.max(spec.min, Math.min(spec.max, Math.round(rawVal)))
                        handleSelectThinkingBudget(clamped, false)
                      }}
                    />
                  </View>
                </If>
                <If
                  when={
                    allowedEffortOptions().length === 0 &&
                    !activeModelCapabilities().supportsThinkingBudget &&
                    activeModelCapabilities().reasoningMode === 'fixed'
                  }
                >
                  <View class="px-2 py-1.5 gap-0.5">
                    <Text class="text-xs font-semibold text-popover-foreground">
                      {tr('settings.model.modelConfig.reasoning.label')}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.model.modelConfig.reasoning.description')}
                    </Text>
                  </View>
                </If>
              </View>
            </Popover>
          </If>
        </If>
      </View>

      <View class="flex-row items-center gap-1">
        {/* Voice input flow (B13) */}
        <If when={activeModelCapabilities().speechRecognition && !isAcpAgent()}>
          <Popover
            open={voice.open()}
            placement="top"
            align="end"
            onOpenChange={voice.setOpen}
            trigger={
              <View
                testID="composer-voice-btn"
                accessibilityLabel={tr('chat.input.voiceInput')}
                class={
                  nativeMaterialEnabled()
                    ? 'h-7 w-7 rounded-full items-center justify-center transition-colors duration-150 hover:bg-accent'
                    : 'h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent'
                }
                style={
                  nativeMaterialEnabled()
                    ? nativeSubtlePillStyle(999)
                    : { borderCurve: 'continuous' as const }
                }
              >
                <Icon
                  name="mic"
                  size={15}
                  color={voice.open() ? token('primary') : token('muted-foreground')}
                />
              </View>
            }
          >
            <View testID="composer-voice-popover" class="w-64 p-1 gap-2">
              <View class="flex-row items-center justify-between">
                <Text class="text-xs font-semibold text-popover-foreground">
                  {tr('chat.input.voiceInput')}
                </Text>
                <If when={voice.busy()}>
                  <Spinner size={12} color={token('primary')} />
                </If>
              </View>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.model.modelConfig.speechRecognition.description')}
              </Text>
              <If when={voiceSandboxInfo()}>
                {(info) => (
                  <WebView
                    src={info().url}
                    allowOrigin={info().origin}
                    incognito
                    style={{ height: 84 }}
                    onMessage={(ev) => {
                      try {
                        const msg = JSON.parse(ev.data) as {
                          recordingId?: number
                          type?: string
                          base64?: string
                          mimeType?: string
                          filename?: string
                          code?: string
                          message?: string
                        }
                        if (!msg.recordingId || msg.recordingId !== voice.recordingId()) return
                        if (msg.type === 'capturing') {
                          voice.setCapturing(msg.recordingId, true)
                        } else if (msg.type === 'audio' && msg.base64) {
                          void voice.transcribe(
                            msg.recordingId,
                            msg.base64,
                            msg.mimeType || 'audio/webm',
                            msg.filename || 'voice.webm'
                          )
                        } else if (msg.type === 'error') {
                          voice.setCapturing(msg.recordingId, false)
                          const errMsg =
                            msg.code === 'not-allowed'
                              ? tr('chat.input.voiceRecognitionPermissionDeniedDescription')
                              : msg.message || tr('chat.input.voiceRecognitionErrorDescription')
                          voice.error.set(errMsg)
                          pushToast({
                            title: tr('chat.input.voiceRecognitionUnsupportedTitle'),
                            description: errMsg,
                            tone: 'error'
                          })
                        } else if (msg.type === 'cancelled') {
                          voice.setOpen(false)
                        }
                      } catch {
                        // ignore malformed message
                      }
                    }}
                  />
                )}
              </If>
              <Button
                variant="outline"
                size="sm"
                icon="upload"
                label={tr('chat.input.transcribeFile')}
                disabled={voice.fileDisabled()}
                onPress={() => void voice.pickFile()}
              />
              <If when={voice.error()}>{(err) => <InlineError message={err()} />}</If>
            </View>
          </Popover>
        </If>

        <If when={!isAcpAgent()}>
          <Popover
            open={configOpen()}
            placement="top"
            align="end"
            onOpenChange={(open) => {
              if (open) {
                configScrollMaxHeight.set(computeInitialConfigScrollMax())
              }
              configOpen.set(open)
            }}
            onPosition={(ev) => {
              const current = configScrollMaxHeight()
              const next = computeNextPopoverScrollMax(ev, current, {
                min: CONFIG_POPOVER_MIN_SCROLL,
                max: CONFIG_POPOVER_MAX_SCROLL,
                chrome: CONFIG_POPOVER_CHROME
              })
              if (Math.abs(next - current) >= 2 || next < current) {
                configScrollMaxHeight.set(next)
              }
            }}
            trigger={
              <View
                testID="composer-config-btn"
                accessibilityLabel={tr('chat.advancedSettings.title')}
                class={
                  nativeMaterialEnabled()
                    ? 'h-7 w-7 rounded-full items-center justify-center transition-colors duration-150 hover:bg-accent'
                    : 'h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent'
                }
                style={
                  nativeMaterialEnabled()
                    ? nativeSubtlePillStyle(999)
                    : { borderCurve: 'continuous' as const }
                }
              >
                <Icon name="sliders-horizontal" size={15} color={token('muted-foreground')} />
              </View>
            }
          >
            <View testID="composer-config-popover" class="w-80 p-1 gap-2">
              <View class="flex-row items-center justify-between gap-2 pb-1 border-b border-border">
                <Text class="text-xs font-semibold text-popover-foreground">
                  {tr('chat.advancedSettings.title')}
                </Text>
                <BaseButton
                  accessibilityLabel={tr('chat.input.mcp.openSettings')}
                  onPress={() => {
                    configOpen.set(false)
                    openSettingsSection('mcp')
                  }}
                  class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent"
                >
                  <Icon name="settings" size={13} color={token('muted-foreground')} />
                </BaseButton>
              </View>

              <Scroll
                testID="composer-config-scroll"
                style={{ maxHeight: configScrollMaxHeight() }}
              >
                <View class="gap-3 pr-1">
                  <If when={activeModelCapabilities().temperatureMode !== 'unsupported'}>
                    <View class="gap-1">
                      <Slider
                        label={tr('chat.advancedSettings.temperature')}
                        showValue
                        disabled={activeModelCapabilities().temperatureMode === 'fixed'}
                        value={Math.round(
                          (activeModelCapabilities().temperatureMode === 'fixed'
                            ? (activeModelCapabilities().fixedTemperature ?? temperatureSetting())
                            : temperatureSetting()) * 100
                        )}
                        min={0}
                        max={200}
                        step={5}
                        formatValue={(v) => (v / 100).toFixed(2).replace(/0$/, '')}
                        onChange={(v) => {
                          if (activeModelCapabilities().temperatureMode === 'fixed') return
                          const next = Math.round(v) / 100
                          void updateActiveGenerationSettings(activeSessionId(), {
                            temperature: next
                          })
                        }}
                      />
                      <If when={activeModelCapabilities().temperatureMode === 'fixed'}>
                        <Text class="text-xs text-muted-foreground">
                          Fixed by model policy ({activeModelCapabilities().fixedTemperature})
                        </Text>
                      </If>
                    </View>
                  </If>

                  <Slider
                    label={tr('chat.advancedSettings.maxTokens')}
                    showValue
                    disabled={maxTokensSliderSpec().min === maxTokensSliderSpec().max}
                    value={maxTokensSliderSpec().value}
                    min={maxTokensSliderSpec().min}
                    max={maxTokensSliderSpec().max}
                    step={maxTokensSliderSpec().step}
                    onChange={(rawVal) => {
                      const spec = maxTokensSliderSpec()
                      const v = Math.max(spec.min, Math.min(spec.max, Math.round(rawVal)))
                      void updateActiveGenerationSettings(activeSessionId(), { maxTokens: v })
                    }}
                  />
                  <If when={maxTokensSetting() < maxTokensSliderSpec().required}>
                    <Button
                      size="sm"
                      variant="outline"
                      label={
                        maxTokensSliderSpec().required > maxTokensSliderSpec().max
                          ? `${allowedEffortOptions().length ? tr('settings.model.modelConfig.reasoningEffort.label') : tr('settings.model.modelConfig.thinkingBudget.label')} → ${tr('settings.model.modelConfig.reasoningEffort.options.none')}`
                          : `${tr('chat.advancedSettings.maxTokens')}  ${maxTokensSetting()} → ${maxTokensSliderSpec().required}`
                      }
                      onPress={() => {
                        const spec = maxTokensSliderSpec()
                        if (spec.required > spec.max) {
                          if (allowedEffortOptions().length) handleSelectEffort('off')
                          else handleSelectThinkingBudget(0)
                        } else
                          void updateActiveGenerationSettings(activeSessionId(), {
                            maxTokens: spec.required
                          })
                      }}
                    />
                  </If>
                  <TextArea
                    label={tr('chat.advancedSettings.systemPrompt')}
                    value={systemPromptSetting()}
                    minHeight={64}
                    onChange={(v) => {
                      void updateActiveGenerationSettings(
                        activeSessionId(),
                        { systemPrompt: v },
                        { debounceMs: 300 }
                      )
                    }}
                  />

                  <ComposerToolsConfigSection
                    open={configOpen()}
                    onClosePopover={() => configOpen.set(false)}
                  />
                </View>
              </Scroll>
            </View>
          </Popover>
        </If>

        <DropdownMenu
          placement="top"
          align="end"
          popupTestID="composer-permission-popover"
          itemTestIDPrefix="permission-option"
          items={[
            {
              id: 'default',
              label: tr('chat.permissionMode.default'),
              icon: permissionModeIconFor('default'),
              iconColor: permissionModeIconColorFor('default'),
              selected: permissionMode() === 'default',
              onSelect: () => handleSelectPermissionMode('default')
            },
            {
              id: 'auto_approve',
              label: tr('chat.permissionMode.autoApprove'),
              icon: permissionModeIconFor('auto_approve'),
              iconColor: permissionModeIconColorFor('auto_approve'),
              selected: permissionMode() === 'auto_approve',
              onSelect: () => handleSelectPermissionMode('auto_approve')
            },
            {
              id: 'full_access',
              label: tr('chat.permissionMode.fullAccess'),
              icon: permissionModeIconFor('full_access'),
              iconColor: permissionModeIconColorFor('full_access'),
              selected: permissionMode() === 'full_access',
              onSelect: () => handleSelectPermissionMode('full_access')
            }
          ]}
          trigger={
            <View
              testID="composer-permission-btn"
              accessibilityLabel={permissionModeLabel()}
              class={
                nativeMaterialEnabled()
                  ? 'h-7 w-7 rounded-full items-center justify-center transition-colors duration-150 hover:bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent'
              }
              style={
                nativeMaterialEnabled()
                  ? nativeSubtlePillStyle(999)
                  : { borderCurve: 'continuous' as const }
              }
            >
              <Icon
                testID={`composer-permission-icon-${permissionModeIcon()}`}
                name={permissionModeIcon()}
                size={15}
                color={permissionModeIconColor()}
              />
            </View>
          }
        />

        <If when={isActiveStreaming()}>
          <If when={props.canSend}>
            <BaseButton
              testID="composer-queue-send-btn"
              accessibilityLabel={tr('chat.input.send')}
              onPress={() => {
                if (props.canSend) props.onSend()
              }}
              class={
                nativeMaterialEnabled()
                  ? 'h-8 w-8 rounded-full bg-primary items-center justify-center transition-colors duration-150 hover:opacity-90'
                  : 'h-8 w-8 rounded-lg bg-primary items-center justify-center transition-colors duration-150 hover:opacity-90'
              }
              style={{ borderCurve: 'continuous' }}
            >
              <Icon name="arrow-up" size={16} color={token('primary-foreground')} />
            </BaseButton>
          </If>
          <BaseButton
            testID="composer-stop-btn"
            accessibilityLabel={tr('chat.input.stop')}
            onPress={() => void stopActiveGeneration()}
            class={
              nativeMaterialEnabled()
                ? 'h-8 w-8 rounded-full border border-border bg-background items-center justify-center transition-colors duration-150 hover:bg-accent'
                : 'h-8 w-8 rounded-lg border border-border bg-background items-center justify-center transition-colors duration-150 hover:bg-accent'
            }
            style={{ borderCurve: 'continuous' }}
          >
            <Icon name="square" size={14} color={token('destructive')} />
          </BaseButton>
        </If>
        <If when={!isActiveStreaming()}>
          <BaseButton
            testID="composer-send-btn"
            disabled={!props.canSend}
            accessibilityLabel={tr('chat.input.send')}
            onPress={() => {
              if (props.canSend) props.onSend()
            }}
            class={
              props.canSend
                ? nativeMaterialEnabled()
                  ? 'h-8 w-8 rounded-full bg-primary items-center justify-center transition-colors duration-150 hover:opacity-90'
                  : 'h-8 w-8 rounded-lg bg-primary items-center justify-center transition-colors duration-150 hover:opacity-90'
                : nativeMaterialEnabled()
                  ? 'h-8 w-8 rounded-full bg-muted-foreground/45 items-center justify-center transition-colors duration-150'
                  : 'h-8 w-8 rounded-lg bg-muted-foreground/45 items-center justify-center transition-colors duration-150'
            }
            style={{ borderCurve: 'continuous' }}
          >
            <Icon name="arrow-up" size={16} color={token('primary-foreground')} />
          </BaseButton>
        </If>
      </View>
    </View>
  )
}
