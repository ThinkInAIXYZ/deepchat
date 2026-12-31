import { cleanup, effect, signal, Text, View } from 'nsh'
import {
  coreStatus,
  createConfigClient,
  createOAuthClient,
  createProviderClient
} from '../../../api'
import { loadModelCatalog } from '../../../stores/modelCatalogStore'
import { Badge, Button, InlineError, Input, pushToast, Select, StatusPill, tr } from '../../../ui'

export interface SpecializedProviderFormProps {
  providerId: string
  apiType: string
  connectDisabled: boolean
  showTokenDanceConnect: boolean
  onAuthChanged?: () => void
}

function ProviderConnect(props: {
  provider: 'trace-engine' | 'tokendance'
  disabled: boolean
  onConnected?: () => void
}) {
  const tokenDance = props.provider === 'tokendance'
  const busy = signal(false)
  const code = signal('')
  const error = signal('')
  let attempt = 0

  const cancel = () => {
    if (!busy()) return
    attempt++
    busy.set(false)
    code.set('')
    const client = createOAuthClient()
    void (tokenDance ? client.cancelTokenDanceConnect() : client.cancelTraceEngineConnect()).catch(
      () => {}
    )
  }
  cleanup(cancel)
  effect(() => {
    if (props.disabled) cancel()
  })

  const connect = async () => {
    if (busy() || props.disabled) return
    const id = ++attempt
    busy.set(true)
    error.set('')
    try {
      const client = createOAuthClient()
      if (!tokenDance) {
        const userCode = await client.beginTraceEngineConnect()
        if (id !== attempt) return
        code.set(userCode)
      }
      const connected = tokenDance
        ? await client.connectTokenDance()
        : await client.finishTraceEngineConnect('trace-engine')
      if (id !== attempt || !connected) return
      props.onConnected?.()
      void loadModelCatalog()
      pushToast({ title: tr('settings.provider.loginSuccess'), tone: 'success' })
    } catch (err) {
      if (id === attempt) {
        error.set(err instanceof Error ? err.message : tr('settings.provider.loginFailed'))
      }
    } finally {
      if (id === attempt) {
        busy.set(false)
        code.set('')
      }
    }
  }

  return (
    <View class="rounded-lg border border-border bg-card p-4 gap-3">
      <If when={Boolean(code())}>
        <Text testID="trace-engine-code" class="font-mono text-sm font-semibold">
          {code()}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {tr('settings.provider.traceEngineApprove')}
        </Text>
      </If>
      <If when={Boolean(error())}>
        <InlineError message={error()} />
      </If>
      <View class="flex-row items-center gap-2">
        <Button
          testID={tokenDance ? 'tokendance-connect' : 'trace-engine-connect-button'}
          size="sm"
          label={
            tokenDance
              ? tr('settings.provider.tokenDanceConnect')
              : tr('settings.provider.traceEngineConnect')
          }
          disabled={busy() || props.disabled}
          onPress={() => void connect()}
        />
        <If when={busy()}>
          <Button
            testID={tokenDance ? 'tokendance-cancel' : 'trace-engine-cancel-button'}
            size="sm"
            variant="outline"
            label={tr('common.cancel')}
            onPress={cancel}
          />
        </If>
      </View>
    </View>
  )
}

export function SpecializedProviderForms(props: SpecializedProviderFormProps) {
  const ollamaPullName = signal('')
  const ollamaProgress = signal<string | null>(null)
  const ollamaLocalModels = signal<string[]>([])
  const ollamaRunningModels = signal<string[]>([])

  const azureApiVersion = signal('2024-10-21')
  const bedrockRegion = signal('us-east-1')
  const bedrockAccessKey = signal('')
  const bedrockSecretKey = signal('')
  const geminiHarassment = signal('BLOCK_MEDIUM_AND_ABOVE')
  const voiceAiFormat = signal('mp3')
  const voiceAiLanguage = signal('auto')

  const chatGptConnected = signal(false)
  const chatGptAccount = signal<string | null>(null)
  const chatGptBusy = signal(false)
  const grokConnected = signal(false)
  const grokBusy = signal(false)

  // GitHub Copilot OAuth state (H10)
  const copilotConnected = signal(false)
  const copilotLoggingIn = signal(false)
  const copilotDisconnecting = signal(false)
  const copilotClientId = signal('')
  const copilotFeedback = signal<{ ok: boolean; message: string } | null>(null)

  const isOllama = () => props.apiType === 'ollama' || props.providerId === 'ollama'
  const isAzure = () => props.apiType === 'azure' || props.providerId.includes('azure')
  const isBedrock = () => props.apiType === 'aws-bedrock' || props.providerId.includes('bedrock')
  const isGemini = () =>
    props.apiType === 'gemini' ||
    props.providerId.includes('gemini') ||
    props.providerId.includes('vertex')
  const isVoiceAi = () => props.apiType === 'voiceai' || props.providerId.includes('voiceai')
  const isChatGptOAuth = () =>
    props.providerId === 'openai' ||
    props.providerId === 'openai-codex' ||
    props.providerId === 'openai-responses' ||
    props.providerId === 'chatgpt'
  const isCopilotOAuth = () => props.providerId === 'github-copilot'
  const isGrokOAuth = () => props.providerId === 'grok' || props.providerId === 'xai'

  let offPull: (() => void) | null = null
  cleanup(() => {
    offPull?.()
    offPull = null
  })

  const refreshCopilotStatus = async (pid: string) => {
    if (coreStatus().state !== 'ready') return
    try {
      const providers = await createProviderClient().getProviders()
      if (props.providerId !== pid) return
      const current = providers.find((p) => p.id === pid)
      copilotConnected.set(Boolean(current?.apiKey?.trim()))
      copilotClientId.set(current?.copilotClientId ?? '')
    } catch {
      // ignore
    }
  }

  effect(() => {
    const pid = props.providerId
    if (coreStatus().state !== 'ready') return
    queueMicrotask(() => {
      if (
        pid === 'openai' ||
        pid === 'openai-codex' ||
        pid === 'openai-responses' ||
        pid === 'chatgpt'
      ) {
        void createOAuthClient()
          .getChatGPTStatus()
          .then((st) => {
            chatGptConnected.set(st.state === 'authenticated')
            chatGptAccount.set(st.email ?? null)
          })
          .catch(() => {})
      }
      if (pid === 'github-copilot') {
        copilotFeedback.set(null)
        void refreshCopilotStatus(pid)
      }
      if (pid === 'grok' || pid === 'xai') {
        void createOAuthClient()
          .getXaiGrokStatus()
          .then((st) => grokConnected.set(st.authenticated))
          .catch(() => {})
      }
      if (pid === 'ollama' || props.apiType === 'ollama') {
        void refreshOllama()
        if (!offPull) {
          try {
            offPull = createProviderClient().onOllamaPullProgress((ev) => {
              if (ev.providerId === props.providerId) {
                ollamaProgress.set(
                  `${ev.modelName}: ${ev.status ?? 'downloading'} ${
                    ev.completed && ev.total
                      ? `(${Math.round((ev.completed / ev.total) * 100)}%)`
                      : ''
                  }`
                )
              }
            })
          } catch {
            // standalone mode
          }
        }
      }
    })
  })

  const refreshOllama = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const client = createProviderClient()
      const [local, running] = await Promise.all([
        client.listOllamaModels(props.providerId),
        client.listOllamaRunningModels(props.providerId)
      ])
      ollamaLocalModels.set(local.map((m) => m.name))
      ollamaRunningModels.set(running.map((m) => m.name))
    } catch {
      // ignore
    }
  }

  const startCopilotDeviceFlow = async () => {
    if (copilotLoggingIn() || copilotDisconnecting()) return
    if (coreStatus().state !== 'ready') {
      copilotFeedback.set({ ok: false, message: tr('common.error.requestFailed') })
      return
    }
    const pid = props.providerId
    copilotLoggingIn.set(true)
    copilotFeedback.set(null)
    try {
      const success = await createOAuthClient().startGitHubCopilotDeviceFlowLogin(pid)
      await refreshCopilotStatus(pid)
      if (success) {
        copilotConnected.set(true)
        copilotFeedback.set({
          ok: true,
          message: tr('settings.provider.loginSuccess')
        })
        pushToast({
          title: tr('settings.provider.loginSuccess'),
          tone: 'success',
          durationMs: 2200
        })
        void loadModelCatalog()
        props.onAuthChanged?.()
      } else {
        // Explicit cancellation or incomplete flow: never report false success
        copilotFeedback.set({
          ok: false,
          message: tr('settings.provider.loginFailed')
        })
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('settings.provider.loginFailed')
      await refreshCopilotStatus(pid)
      copilotFeedback.set({ ok: false, message: msg })
      pushToast({
        title: tr('settings.provider.loginFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      copilotLoggingIn.set(false)
    }
  }

  const disconnectCopilot = async () => {
    if (copilotLoggingIn() || copilotDisconnecting() || coreStatus().state !== 'ready') return
    const pid = props.providerId
    copilotDisconnecting.set(true)
    copilotFeedback.set(null)
    try {
      await createProviderClient().updateProviderAtomic(pid, { apiKey: '' })
      copilotConnected.set(false)
      void loadModelCatalog()
      props.onAuthChanged?.()
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      copilotFeedback.set({ ok: false, message: msg })
      pushToast({ title: tr('common.error.operationFailed'), description: msg, tone: 'error' })
    } finally {
      copilotDisconnecting.set(false)
    }
  }

  const saveCopilotClientId = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      await createProviderClient().updateProviderAtomic(props.providerId, {
        copilotClientId: copilotClientId().trim()
      })
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1600 })
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      copilotFeedback.set({ ok: false, message: msg })
    }
  }

  return (
    <View class="gap-3">
      <If when={isOllama()}>
        <View class="rounded-lg border border-border bg-card p-4 gap-2.5">
          <View class="flex-row items-center justify-between">
            <Text class="text-xs font-semibold text-foreground">Ollama</Text>
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label={tr('settings.provider.refreshingModels').replace('...', '')}
              onPress={() => void refreshOllama()}
            />
          </View>
          <View class="flex-row items-end gap-2">
            <View class="flex-1">
              <Input
                label="Pull Model"
                value={ollamaPullName()}
                placeholder="qwen2.5-coder:14b"
                onChange={(v) => ollamaPullName.set(v)}
              />
            </View>
            <Button
              variant="primary"
              size="md"
              icon="download"
              label="Pull"
              onPress={() => {
                const name = ollamaPullName().trim()
                if (!name) return
                if (coreStatus().state === 'ready') {
                  void createProviderClient()
                    .pullOllamaModels(props.providerId, name)
                    .then(() =>
                      pushToast({ title: `Pulled ${name}`, tone: 'success', durationMs: 2200 })
                    )
                    .catch((err) =>
                      pushToast({
                        title: tr('common.error.operationFailed'),
                        description: err instanceof Error ? err.message : String(err),
                        tone: 'error'
                      })
                    )
                }
              }}
            />
          </View>
          <If when={ollamaProgress()}>
            {(msg) => <Text class="text-xs text-muted-foreground">{msg()}</Text>}
          </If>
          <If when={ollamaLocalModels().length > 0}>
            <View class="flex-row flex-wrap gap-1">
              <Each of={ollamaLocalModels()}>{(m) => <Badge label={m()} variant="outline" />}</Each>
            </View>
          </If>
          <If when={ollamaRunningModels().length > 0}>
            <View class="flex-row flex-wrap gap-1">
              <Each of={ollamaRunningModels()}>
                {(m) => <Badge label={`Running: ${m()}`} variant="success" />}
              </Each>
            </View>
          </If>
        </View>
      </If>

      <If when={isAzure()}>
        <View class="rounded-lg border border-border bg-card p-4 gap-2">
          <Text class="text-xs font-semibold text-foreground">Azure OpenAI</Text>
          <View class="flex-row items-end gap-2">
            <View class="flex-1">
              <Input
                label={tr('settings.provider.vertexApiVersion')}
                value={azureApiVersion()}
                onChange={(v) => azureApiVersion.set(v)}
              />
            </View>
            <Button
              variant="outline"
              size="md"
              label={tr('common.save')}
              onPress={() => {
                if (coreStatus().state !== 'ready') return
                void createConfigClient()
                  .setAzureApiVersion(azureApiVersion())
                  .then(() =>
                    pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
                  )
                  .catch((err) =>
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: err instanceof Error ? err.message : String(err),
                      tone: 'error'
                    })
                  )
              }}
            />
          </View>
        </View>
      </If>

      <If when={isBedrock()}>
        <View class="rounded-lg border border-border bg-card p-4 gap-2.5">
          <Text class="text-xs font-semibold text-foreground">AWS Bedrock</Text>
          <Input
            label={tr('settings.provider.regionPlaceholder')}
            value={bedrockRegion()}
            onChange={(v) => bedrockRegion.set(v)}
          />
          <Input
            label={tr('settings.provider.accessKeyIdPlaceholder')}
            masked
            value={bedrockAccessKey()}
            placeholder="AKIA..."
            onChange={(v) => bedrockAccessKey.set(v)}
          />
          <Input
            label={tr('settings.provider.secretAccessKeyPlaceholder')}
            masked
            value={bedrockSecretKey()}
            placeholder="••••••••"
            onChange={(v) => bedrockSecretKey.set(v)}
          />
          <View class="flex-row justify-end">
            <Button
              variant="outline"
              size="sm"
              label={tr('common.save')}
              onPress={() => {
                if (coreStatus().state !== 'ready') return
                void createConfigClient()
                  .setAwsBedrockCredential({
                    region: bedrockRegion(),
                    accessKeyId: bedrockAccessKey(),
                    secretAccessKey: bedrockSecretKey()
                  })
                  .then(() => {
                    bedrockAccessKey.set('')
                    bedrockSecretKey.set('')
                    pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 2000 })
                  })
                  .catch((err) =>
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: err instanceof Error ? err.message : String(err),
                      tone: 'error'
                    })
                  )
              }}
            />
          </View>
        </View>
      </If>

      <If when={isGemini()}>
        <View class="rounded-lg border border-border bg-card p-4 gap-2">
          <Text class="text-xs font-semibold text-foreground">Gemini / Vertex Safety</Text>
          <Select
            label="Harassment Filter"
            value={geminiHarassment()}
            items={[
              { value: 'BLOCK_NONE', title: 'Block None' },
              { value: 'BLOCK_ONLY_HIGH', title: 'Block Only High' },
              { value: 'BLOCK_MEDIUM_AND_ABOVE', title: 'Block Medium & Above' },
              { value: 'BLOCK_LOW_AND_ABOVE', title: 'Block Low & Above' }
            ]}
            onChange={(val) => {
              if (!val) return
              geminiHarassment.set(val)
              if (coreStatus().state === 'ready') {
                void createConfigClient()
                  .setGeminiSafety(
                    'HARM_CATEGORY_HARASSMENT',
                    val as
                      | 'BLOCK_NONE'
                      | 'BLOCK_ONLY_HIGH'
                      | 'BLOCK_MEDIUM_AND_ABOVE'
                      | 'BLOCK_LOW_AND_ABOVE'
                  )
                  .catch(() => {})
              }
            }}
          />
        </View>
      </If>

      <If when={isVoiceAi()}>
        <View class="rounded-lg border border-border bg-card p-4 gap-2.5">
          <Text class="text-xs font-semibold text-foreground">VoiceAI</Text>
          <View class="flex-row gap-2">
            <View class="flex-1">
              <Input
                label="Audio Format"
                value={voiceAiFormat()}
                onChange={(v) => voiceAiFormat.set(v)}
              />
            </View>
            <View class="flex-1">
              <Input
                label={tr('settings.common.language')}
                value={voiceAiLanguage()}
                onChange={(v) => voiceAiLanguage.set(v)}
              />
            </View>
          </View>
          <View class="flex-row justify-end">
            <Button
              variant="outline"
              size="sm"
              label={tr('common.save')}
              onPress={() => {
                if (coreStatus().state !== 'ready') return
                void createConfigClient()
                  .updateVoiceAIConfig({
                    audioFormat: voiceAiFormat(),
                    language: voiceAiLanguage()
                  })
                  .then(() =>
                    pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
                  )
                  .catch((err) =>
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: err instanceof Error ? err.message : String(err),
                      tone: 'error'
                    })
                  )
              }}
            />
          </View>
        </View>
      </If>

      <If when={isChatGptOAuth()}>
        <View class="rounded-lg border border-border bg-card p-4 gap-2.5">
          <View class="flex-row items-center justify-between gap-2">
            <View class="gap-1">
              <Text class="text-xs font-semibold text-foreground">ChatGPT Official Login</Text>
              <StatusPill
                status={chatGptConnected() ? 'connected' : 'idle'}
                label={
                  chatGptConnected()
                    ? (chatGptAccount() ?? tr('settings.provider.enabled'))
                    : tr('settings.provider.disabled')
                }
              />
            </View>
            <View class="flex-row gap-1.5">
              <Button
                variant="outline"
                size="sm"
                icon="external-link"
                loading={chatGptBusy()}
                label={tr('settings.mcp.enterpriseProfiles.signIn')}
                onPress={() => {
                  if (chatGptBusy() || coreStatus().state !== 'ready') return
                  chatGptBusy.set(true)
                  void createOAuthClient()
                    .startChatGPTLogin({ requestPlanConsent: true })
                    .then((st) => {
                      chatGptConnected.set(st.state === 'authenticated')
                      chatGptAccount.set(st.email ?? null)
                    })
                    .catch((err) =>
                      pushToast({
                        title: tr('settings.provider.loginFailed'),
                        description: err instanceof Error ? err.message : String(err),
                        tone: 'error'
                      })
                    )
                    .finally(() => chatGptBusy.set(false))
                }}
              />
              <If when={chatGptConnected()}>
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={chatGptBusy()}
                  label={tr('settings.mcp.enterpriseProfiles.signOut')}
                  onPress={() => {
                    if (chatGptBusy() || coreStatus().state !== 'ready') return
                    chatGptBusy.set(true)
                    void createOAuthClient()
                      .logoutChatGPT()
                      .then(() => {
                        chatGptConnected.set(false)
                        chatGptAccount.set(null)
                      })
                      .catch((err) =>
                        pushToast({
                          title: tr('common.error.operationFailed'),
                          description: err instanceof Error ? err.message : String(err),
                          tone: 'error'
                        })
                      )
                      .finally(() => chatGptBusy.set(false))
                  }}
                />
              </If>
            </View>
          </View>
        </View>
      </If>

      <If when={props.providerId === 'trace-engine'}>
        <ProviderConnect
          provider="trace-engine"
          disabled={props.connectDisabled}
          onConnected={props.onAuthChanged}
        />
      </If>

      <If when={props.providerId === 'tokendance' && props.showTokenDanceConnect}>
        <ProviderConnect
          provider="tokendance"
          disabled={props.connectDisabled}
          onConnected={props.onAuthChanged}
        />
      </If>

      <If when={isCopilotOAuth()}>
        <View testID="copilot-oauth-card" class="rounded-lg border border-border bg-card p-4 gap-3">
          <View class="flex-row items-center justify-between gap-2">
            <View class="gap-1">
              <Text class="text-xs font-semibold text-foreground">GitHub Copilot OAuth</Text>
              <StatusPill
                status={copilotConnected() ? 'connected' : 'idle'}
                label={
                  copilotConnected()
                    ? tr('settings.provider.enabled')
                    : tr('settings.provider.disabled')
                }
              />
            </View>
            <View class="flex-row items-center gap-1.5">
              <Button
                testID="copilot-device-login-btn"
                variant="outline"
                size="sm"
                icon="external-link"
                loading={copilotLoggingIn()}
                disabled={copilotLoggingIn() || copilotDisconnecting()}
                label={tr('settings.mcp.enterpriseProfiles.signIn')}
                onPress={() => void startCopilotDeviceFlow()}
              />
              <If when={copilotConnected()}>
                <Button
                  testID="copilot-disconnect-btn"
                  variant="ghost"
                  size="sm"
                  loading={copilotDisconnecting()}
                  disabled={copilotLoggingIn() || copilotDisconnecting()}
                  label={tr('settings.mcp.enterpriseProfiles.signOut')}
                  onPress={() => void disconnectCopilot()}
                />
              </If>
            </View>
          </View>

          <View class="flex-row items-end gap-2">
            <Input
              label="Client ID"
              value={copilotClientId()}
              placeholder="GitHub OAuth App Client ID"
              class="flex-1"
              onChange={(v) => copilotClientId.set(v)}
            />
            <Button
              variant="outline"
              size="md"
              label={tr('common.save')}
              disabled={copilotLoggingIn() || copilotDisconnecting()}
              onPress={() => void saveCopilotClientId()}
            />
          </View>

          <If when={copilotFeedback()}>
            {(fb) => (
              <View testID="copilot-oauth-feedback">
                <If when={fb().ok}>
                  <Badge label={fb().message} variant="success" />
                </If>
                <If when={!fb().ok}>
                  <InlineError message={fb().message} />
                </If>
              </View>
            )}
          </If>
        </View>
      </If>

      <If when={isGrokOAuth()}>
        <View class="rounded-lg border border-border bg-card p-4 flex-row items-center justify-between gap-2">
          <View class="gap-1">
            <Text class="text-xs font-semibold text-foreground">xAI Grok Official Login</Text>
            <StatusPill
              status={grokConnected() ? 'connected' : 'idle'}
              label={
                grokConnected() ? tr('settings.provider.enabled') : tr('settings.provider.disabled')
              }
            />
          </View>
          <Button
            variant="outline"
            size="sm"
            icon="external-link"
            loading={grokBusy()}
            label={
              grokConnected()
                ? tr('settings.mcp.enterpriseProfiles.signOut')
                : tr('settings.mcp.enterpriseProfiles.signIn')
            }
            onPress={() => {
              if (grokBusy() || coreStatus().state !== 'ready') return
              grokBusy.set(true)
              const oauth = createOAuthClient()
              const task = grokConnected()
                ? oauth.logoutXaiGrok().then(() => grokConnected.set(false))
                : oauth.startXaiGrokDeviceLogin().then((st) => grokConnected.set(st.authenticated))
              void task
                .catch((err) =>
                  pushToast({
                    title: tr('settings.provider.loginFailed'),
                    description: err instanceof Error ? err.message : String(err),
                    tone: 'error'
                  })
                )
                .finally(() => grokBusy.set(false))
            }}
          />
        </View>
      </If>
    </View>
  )
}
