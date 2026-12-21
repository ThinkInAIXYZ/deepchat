import { cleanup, signal, Text, View } from 'nsh'
import {
  coreStatus,
  createConfigClient,
  createOAuthClient,
  createProviderClient
} from '../../../api'
import { Badge, Button, Input, pushToast, Select, StatusPill } from '../../../ui'

export interface SpecializedProviderFormProps {
  providerId: string
  apiType: string
}

export function SpecializedProviderForms(props: SpecializedProviderFormProps) {
  // Ollama local runtime state
  const ollamaPullName = signal('')
  const ollamaProgress = signal<string | null>(null)
  const ollamaLocalModels = signal<string[]>([])
  const ollamaRunningModels = signal<string[]>([])

  // Azure / Bedrock / Vertex / VoiceAI state (one-way secret submit; never caches plaintext secret!)
  const azureApiVersion = signal('2024-10-21')
  const bedrockRegion = signal('us-east-1')
  const bedrockAccessKey = signal('')
  const bedrockSecretKey = signal('')
  const geminiHarassment = signal('BLOCK_MEDIUM_AND_ABOVE')
  const voiceAiFormat = signal('mp3')
  const voiceAiLanguage = signal('auto')

  // OAuth status summaries (status-only; zero OAuth tokens held in TSX state!)
  const chatGptConnected = signal(false)
  const chatGptAccount = signal<string | null>(null)
  const grokConnected = signal(false)

  if (coreStatus().state === 'ready') {
    const oauth = createOAuthClient()
    void oauth
      .getChatGPTStatus()
      .then((st) => {
        chatGptConnected.set(st.state === 'authenticated')
        chatGptAccount.set(st.email ?? null)
      })
      .catch(() => {})
    void oauth
      .getXaiGrokStatus()
      .then((st) => {
        grokConnected.set(st.authenticated)
      })
      .catch(() => {})
    try {
      const offPull = createProviderClient().onOllamaPullProgress((ev) => {
        if (ev.providerId === props.providerId) {
          ollamaProgress.set(
            `${ev.modelName}: ${ev.status ?? 'downloading'} ${
              ev.completed && ev.total ? `(${Math.round((ev.completed / ev.total) * 100)}%)` : ''
            }`
          )
        }
      })
      cleanup(offPull)
    } catch {
      // standalone mode
    }
  }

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
      <If when={props.apiType === 'ollama' || props.providerId === 'ollama'}>
        <View class="rounded-lg border border-border bg-background p-3 gap-2.5">
          <View class="flex-row items-center justify-between">
            <Text class="text-xs font-semibold text-foreground">Ollama Local Runtime</Text>
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label="Refresh Models"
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
          <If when={ollamaRunningModels().length > 0}>
            <View class="flex-row flex-wrap gap-1">
              <Each of={ollamaRunningModels()}>
                {(m) => <Badge label={`Running: ${m()}`} variant="success" />}
              </Each>
            </View>
          </If>
        </View>
      </If>

      <If when={props.apiType === 'azure' || props.providerId.includes('azure')}>
        <View class="rounded-lg border border-border bg-background p-3 gap-2">
          <Text class="text-xs font-semibold text-foreground">Azure OpenAI Configuration</Text>
          <View class="flex-row items-end gap-2">
            <View class="flex-1">
              <Input
                label="API Version"
                value={azureApiVersion()}
                onChange={(v) => azureApiVersion.set(v)}
              />
            </View>
            <Button
              variant="outline"
              size="md"
              label="Apply"
              onPress={() => {
                if (coreStatus().state === 'ready') {
                  void createConfigClient().setAzureApiVersion(azureApiVersion())
                }
                pushToast({ title: 'Azure API version updated', tone: 'success', durationMs: 1800 })
              }}
            />
          </View>
        </View>
      </If>

      <If when={props.apiType === 'aws-bedrock' || props.providerId.includes('bedrock')}>
        <View class="rounded-lg border border-border bg-background p-3 gap-2">
          <Text class="text-xs font-semibold text-foreground">AWS Bedrock Credentials</Text>
          <Input
            label="AWS Region"
            value={bedrockRegion()}
            onChange={(v) => bedrockRegion.set(v)}
          />
          <Input
            label="Access Key ID (write-only)"
            masked
            value={bedrockAccessKey()}
            placeholder="Enter new access key"
            onChange={(v) => bedrockAccessKey.set(v)}
          />
          <Input
            label="Secret Access Key (write-only)"
            masked
            value={bedrockSecretKey()}
            placeholder="Enter new secret key"
            onChange={(v) => bedrockSecretKey.set(v)}
          />
          <Button
            variant="outline"
            size="sm"
            label="Save AWS Credentials"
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
              pushToast({
                title: 'Bedrock credentials submitted',
                tone: 'success',
                durationMs: 2000
              })
            }}
          />
        </View>
      </If>

      <If
        when={
          props.apiType === 'gemini' ||
          props.providerId.includes('gemini') ||
          props.providerId.includes('vertex')
        }
      >
        <View class="rounded-lg border border-border bg-background p-3 gap-2">
          <Text class="text-xs font-semibold text-foreground">
            Gemini / Vertex Safety Threshold
          </Text>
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

      <If when={props.apiType === 'voiceai' || props.providerId.includes('voiceai')}>
        <View class="rounded-lg border border-border bg-background p-3 gap-2">
          <Text class="text-xs font-semibold text-foreground">VoiceAI Audio Settings</Text>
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
                label="Language"
                value={voiceAiLanguage()}
                onChange={(v) => voiceAiLanguage.set(v)}
              />
            </View>
          </View>
          <Button
            variant="outline"
            size="sm"
            label="Save VoiceAI Config"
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
      </If>

      <View class="rounded-lg border border-border bg-background p-3 gap-2.5">
        <Text class="text-xs font-semibold text-foreground">
          Official OAuth Sign-In (External Browser)
        </Text>
        <View class="flex-row items-center justify-between gap-2">
          <View class="gap-0.5">
            <Text class="text-xs font-medium text-foreground">ChatGPT Official Login</Text>
            <StatusPill
              status={chatGptConnected() ? 'connected' : 'idle'}
              label={chatGptConnected() ? (chatGptAccount() ?? 'Signed in') : 'Not signed in'}
            />
          </View>
          <View class="flex-row gap-1.5">
            <Button
              variant="outline"
              size="sm"
              icon="external-link"
              label={chatGptConnected() ? 'Re-authenticate' : 'Sign In'}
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
                label="Sign Out"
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

        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-medium text-foreground">GitHub Copilot OAuth</Text>
          <Button
            variant="outline"
            size="sm"
            icon="external-link"
            label="Device Flow Login"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createOAuthClient().startGitHubCopilotDeviceFlowLogin(props.providerId)
              }
            }}
          />
        </View>

        <View class="flex-row items-center justify-between gap-2">
          <View class="gap-0.5">
            <Text class="text-xs font-medium text-foreground">xAI Grok Official Login</Text>
            <StatusPill
              status={grokConnected() ? 'connected' : 'idle'}
              label={grokConnected() ? 'Signed in' : 'Not signed in'}
            />
          </View>
          <Button
            variant="outline"
            size="sm"
            icon="external-link"
            label={grokConnected() ? 'Sign Out' : 'Device Login'}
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
      </View>
    </View>
  )
}
