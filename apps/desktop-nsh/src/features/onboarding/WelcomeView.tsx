import { cleanup, effect, signal, Text, View } from 'nsh'
import { t } from 'nsh/i18n'
import type { ChatGPTAuthStatus } from '@shared/contracts/routes'
import { coreStatus, createOAuthClient } from '../../api'
import { openSettingsSection } from '../../stores/app'
import {
  dismissOnboarding,
  loadModelCatalog,
  onboardingRequired
} from '../../stores/modelCatalogStore'
import { sendChatMessage } from '../../stores/chatStreamStore'
import { Badge, Button, Icon, InlineError, pushToast, SectionCard, Spinner } from '../../ui'

const STARTER_PROMPTS = [
  {
    id: 'code-review',
    icon: 'code' as const,
    title: 'Review a diff or codebase',
    prompt: 'Analyze the architecture of this workspace and highlight key refactoring priorities.'
  },
  {
    id: 'debug',
    icon: 'terminal' as const,
    title: 'Debug a failing command',
    prompt: 'Help me diagnose why a local build or test suite is failing step by step.'
  },
  {
    id: 'summarize',
    icon: 'book-open' as const,
    title: 'Draft a technical design',
    prompt: 'Draft a concise RFC covering goals, architecture invariants, and rollout plan.'
  }
]

export function WelcomeView() {
  const oauthStatus = signal<ChatGPTAuthStatus | null>(null)
  const oauthBusy = signal(false)
  const oauthError = signal<string | null>(null)

  const handleStatusUpdate = (status: ChatGPTAuthStatus) => {
    oauthStatus.set(status)
    if (status.error) {
      oauthError.set(status.error)
    } else if (status.state === 'authenticated') {
      oauthError.set(null)
      pushToast({
        title: 'Connected to ChatGPT',
        description: status.email || undefined,
        tone: 'success'
      })
      void dismissOnboarding()
      void loadModelCatalog()
    }
  }

  let unsubOAuth: (() => void) | null = null
  effect(() => {
    if (coreStatus().state !== 'ready') return
    const client = createOAuthClient()
    if (!unsubOAuth) {
      try {
        unsubOAuth = client.onChatGPTStatusChanged(handleStatusUpdate)
      } catch {
        // ignore in offline tests
      }
    }
    queueMicrotask(() => {
      void client
        .getChatGPTStatus()
        .then((st) => oauthStatus.set(st))
        .catch(() => {})
    })
  })
  cleanup(() => {
    unsubOAuth?.()
    unsubOAuth = null
  })

  const startChatGptSignIn = async () => {
    if (coreStatus().state !== 'ready') {
      oauthError.set('Core runtime is unavailable. Please reconnect Core first.')
      return
    }
    oauthBusy.set(true)
    oauthError.set(null)
    try {
      const next = await createOAuthClient().startChatGPTLogin({ requestPlanConsent: true })
      handleStatusUpdate(next)
    } catch (error) {
      oauthError.set(error instanceof Error ? error.message : String(error))
    } finally {
      oauthBusy.set(false)
    }
  }

  const reopenBrowser = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const next = await createOAuthClient().reopenChatGPTBrowser()
      handleStatusUpdate(next)
    } catch (error) {
      oauthError.set(error instanceof Error ? error.message : String(error))
    }
  }

  const cancelSignIn = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const next = await createOAuthClient().cancelChatGPTLogin()
      oauthStatus.set(next)
      oauthError.set(null)
    } catch (error) {
      oauthError.set(error instanceof Error ? error.message : String(error))
    }
  }

  const isWaitingOAuth = () => oauthStatus()?.state === 'pending-browser'

  return (
    <View class="flex-1 items-center justify-center p-8 bg-background">
      <View class="w-full max-w-2xl gap-6">
        <View class="items-center gap-2">
          <View class="w-12 h-12 rounded-2xl bg-primary items-center justify-center">
            <Icon name="sparkles" size={24} color="#ffffff" />
          </View>
          <Text class="text-2xl font-semibold text-foreground">Welcome to DeepChat</Text>
          <Text class="text-sm text-muted-foreground text-center">
            {onboardingRequired()
              ? 'Sign in with ChatGPT, connect an LLM provider, or use local Ollama to start chatting.'
              : t('common.newChat')}
          </Text>
        </View>

        <If when={onboardingRequired()}>
          <SectionCard
            title="Configure Your First Model Provider"
            description="Sign in directly with ChatGPT OAuth or configure OpenAI, Anthropic, Google Gemini, DeepSeek, Ollama, or OpenAI-compatible APIs."
            action={
              <Button
                testID="onboarding-open-providers-btn"
                variant="primary"
                size="sm"
                icon="settings"
                label="Configure Providers"
                onPress={() => openSettingsSection('providers')}
              />
            }
          >
            <View class="gap-3">
              <View class="flex-row items-center gap-2 flex-wrap">
                <If when={!isWaitingOAuth() && oauthStatus()?.state !== 'authenticated'}>
                  <Button
                    testID="onboarding-chatgpt-oauth-btn"
                    variant="outline"
                    size="sm"
                    icon="sparkles"
                    label="Sign in with ChatGPT"
                    loading={oauthBusy()}
                    onPress={() => void startChatGptSignIn()}
                  />
                </If>
                <If when={isWaitingOAuth()}>
                  <View class="flex-row items-center gap-2">
                    <Spinner size={14} />
                    <Text class="text-xs text-muted-foreground">
                      Waiting for browser sign-in...
                    </Text>
                    <Button
                      variant="outline"
                      size="sm"
                      icon="external-link"
                      label="Reopen Browser"
                      onPress={() => void reopenBrowser()}
                    />
                    <Button
                      variant="ghost"
                      size="sm"
                      label="Cancel"
                      onPress={() => void cancelSignIn()}
                    />
                  </View>
                </If>
                <If when={oauthStatus()?.state === 'authenticated'}>
                  <Badge
                    label={`Connected${oauthStatus()?.email ? ` (${oauthStatus()?.email})` : ''}`}
                    variant="success"
                  />
                </If>
                <Button
                  testID="onboarding-skip-btn"
                  variant="ghost"
                  size="sm"
                  label="Skip to Chat"
                  onPress={() => void dismissOnboarding()}
                />
              </View>
              <If when={oauthError()}>{(err) => <InlineError message={err()} />}</If>
            </View>
          </SectionCard>
        </If>

        <View class="flex-row gap-3">
          <Each of={STARTER_PROMPTS}>
            {(item) => (
              <View class="flex-1 rounded-xl border border-border bg-card p-3.5 gap-2">
                <Icon name={item().icon} size={18} />
                <Text class="text-sm font-medium text-card-foreground">{item().title}</Text>
                <Button
                  variant="ghost"
                  size="sm"
                  label="Try prompt"
                  onPress={() => {
                    void dismissOnboarding()
                    void sendChatMessage(item().prompt)
                  }}
                />
              </View>
            )}
          </Each>
        </View>
      </View>
    </View>
  )
}
