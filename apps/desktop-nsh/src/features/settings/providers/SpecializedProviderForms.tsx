import { cleanup, effect, signal, Text, View } from 'nsh'
import {
  coreStatus,
  createConfigClient,
  createOAuthClient,
  createProviderClient
} from '../../../api'
import { Badge, Button, Input, pushToast, Select, StatusPill, tr } from '../../../ui'

export interface SpecializedProviderFormProps {
  providerId: string
  apiType: string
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
  const grokConnected = signal(false)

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
                if (coreStatus().state === 'ready') {
                  void createConfigClient().setAzureApiVersion(azureApiVersion())
                }
                pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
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
                if (coreStatus().state === 'ready') {
                  void createConfigClient().setAwsBedrockCredential({
                    region: bedrockRegion(),
                    accessKeyId: bedrockAccessKey(),
                    secretAccessKey: bedrockSecretKey()
                  })
                }
                bedrockAccessKey.set('')
                bedrockSecretKey.set('')
                pushToast({ title: tr('common.save'), tone: 'success', durationMs: 2000 })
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
                void createConfigClient().setGeminiSafety(
                  'HARM_CATEGORY_HARASSMENT',
                  val as
                    | 'BLOCK_NONE'
                    | 'BLOCK_ONLY_HIGH'
                    | 'BLOCK_MEDIUM_AND_ABOVE'
                    | 'BLOCK_LOW_AND_ABOVE'
                )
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
                if (coreStatus().state === 'ready') {
                  void createConfigClient().updateVoiceAIConfig({
                    audioFormat: voiceAiFormat(),
                    language: voiceAiLanguage()
                  })
                }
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
                label={tr('settings.mcp.enterpriseProfiles.signIn')}
                onPress={() => {
                  if (coreStatus().state === 'ready') {
                    void createOAuthClient()
                      .startChatGPTLogin({ requestPlanConsent: true })
                      .then((st) => chatGptConnected.set(st.state === 'authenticated'))
                  }
                }}
              />
              <If when={chatGptConnected()}>
                <Button
                  variant="ghost"
                  size="sm"
                  label={tr('settings.mcp.enterpriseProfiles.signOut')}
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createOAuthClient()
                        .logoutChatGPT()
                        .then(() => chatGptConnected.set(false))
                    }
                  }}
                />
              </If>
            </View>
          </View>
        </View>
      </If>

      <If when={isCopilotOAuth()}>
        <View class="rounded-lg border border-border bg-card p-4 flex-row items-center justify-between gap-2">
          <Text class="text-xs font-semibold text-foreground">GitHub Copilot OAuth</Text>
          <Button
            variant="outline"
            size="sm"
            icon="external-link"
            label={tr('settings.mcp.enterpriseProfiles.signIn')}
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createOAuthClient().startGitHubCopilotDeviceFlowLogin(props.providerId)
              }
            }}
          />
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
            label={
              grokConnected()
                ? tr('settings.mcp.enterpriseProfiles.signOut')
                : tr('settings.mcp.enterpriseProfiles.signIn')
            }
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              const oauth = createOAuthClient()
              if (grokConnected()) {
                void oauth.logoutXaiGrok().then(() => grokConnected.set(false))
              } else {
                void oauth
                  .startXaiGrokDeviceLogin()
                  .then((st) => grokConnected.set(st.authenticated))
              }
            }}
          />
        </View>
      </If>
    </View>
  )
}
