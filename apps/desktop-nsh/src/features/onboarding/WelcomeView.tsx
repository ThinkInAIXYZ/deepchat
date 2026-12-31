import { cleanup, effect, signal, Text, View } from 'nsh'
import type { ChatGPTAuthStatus } from '@shared/contracts/routes'
import { coreStatus, createOAuthClient } from '../../api'
import { openSettingsSection } from '../../stores/app'
import {
  dismissOnboarding,
  loadModelCatalog,
  onboardingRequired
} from '../../stores/modelCatalogStore'
import { selectedAgentId } from '../../stores/projectStore'
import { activeSessionId, updateComposerDraft } from '../../stores/sessionStore'
import { Badge, Button, Icon, InlineError, pushToast, SectionCard, Spinner, tr } from '../../ui'
import { focusChatComposerInput } from '../composer/ChatComposer'

const STARTER_PROMPTS = [
  {
    id: 'code-review',
    icon: 'code' as const,
    titleKey: 'welcome.nsh.starterPrompts.codeReview.title',
    promptKey: 'welcome.nsh.starterPrompts.codeReview.prompt'
  },
  {
    id: 'debug',
    icon: 'terminal' as const,
    titleKey: 'welcome.nsh.starterPrompts.debug.title',
    promptKey: 'welcome.nsh.starterPrompts.debug.prompt'
  },
  {
    id: 'summarize',
    icon: 'book-open' as const,
    titleKey: 'welcome.nsh.starterPrompts.design.title',
    promptKey: 'welcome.nsh.starterPrompts.design.prompt'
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
        title: tr('chatgpt.connected'),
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
      oauthError.set(tr('welcome.nsh.coreUnavailable'))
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
    <View testID="welcome-view" class="flex-1 items-center justify-center p-8 bg-background">
      <View class="w-full max-w-2xl gap-6">
        <View class="items-center gap-2">
          <View class="w-12 h-12 rounded-2xl bg-primary items-center justify-center">
            <Icon name="sparkles" size={24} color="#ffffff" />
          </View>
          <Text class="text-2xl font-semibold text-foreground">{tr('welcome.title')}</Text>
          <Text class="text-sm text-muted-foreground text-center">
            {onboardingRequired() ? tr('welcome.nsh.subtitle') : tr('common.newChat')}
          </Text>
        </View>

        <If when={onboardingRequired()}>
          <SectionCard
            title={tr('welcome.nsh.providerCardTitle')}
            description={tr('welcome.nsh.providerCardDescription')}
            action={
              <Button
                testID="onboarding-open-providers-btn"
                variant="primary"
                size="sm"
                icon="settings"
                label={tr('welcome.nsh.configureProviders')}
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
                    label={tr('welcome.nsh.signInWithChatGpt')}
                    loading={oauthBusy()}
                    onPress={() => void startChatGptSignIn()}
                  />
                </If>
                <If when={isWaitingOAuth()}>
                  <View class="flex-row items-center gap-2">
                    <Spinner size={14} />
                    <Text class="text-xs text-muted-foreground">{tr('chatgpt.waiting')}</Text>
                    <Button
                      variant="outline"
                      size="sm"
                      icon="external-link"
                      label={tr('chatgpt.reopenBrowser')}
                      onPress={() => void reopenBrowser()}
                    />
                    <Button
                      variant="ghost"
                      size="sm"
                      label={tr('common.cancel')}
                      onPress={() => void cancelSignIn()}
                    />
                  </View>
                </If>
                <If when={oauthStatus()?.state === 'authenticated'}>
                  <Badge
                    label={
                      oauthStatus()?.email
                        ? tr('chatgpt.connectedAs', { email: oauthStatus()!.email! })
                        : tr('chatgpt.connected')
                    }
                    variant="success"
                  />
                </If>
                <Button
                  testID="onboarding-skip-btn"
                  variant="ghost"
                  size="sm"
                  label={tr('welcome.nsh.skipToChat')}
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
                <Text class="text-sm font-medium text-card-foreground">{tr(item().titleKey)}</Text>
                <Button
                  testID={`onboarding-starter-prompt-${item().id}`}
                  variant="ghost"
                  size="sm"
                  label={tr('welcome.nsh.tryPrompt')}
                  onPress={() => {
                    const promptText = tr(item().promptKey)
                    updateComposerDraft(
                      activeSessionId(),
                      (prev) => ({ ...prev, text: promptText }),
                      selectedAgentId() || 'deepchat'
                    )
                    void dismissOnboarding()
                    queueMicrotask(() => focusChatComposerInput())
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
