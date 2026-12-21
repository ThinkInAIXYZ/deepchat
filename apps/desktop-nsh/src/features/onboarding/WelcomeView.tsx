import { Text, View } from 'nsh'
import { t } from 'nsh/i18n'
import { openSettingsSection } from '../../stores/app'
import { onboardingRequired } from '../../stores/modelCatalogStore'
import { sendChatMessage } from '../../stores/chatStreamStore'
import { Button, Icon, SectionCard } from '../../ui'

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
              ? 'Connect an LLM provider or local Ollama runtime to start chatting.'
              : t('common.newChat')}
          </Text>
        </View>

        <If when={onboardingRequired()}>
          <SectionCard
            title="Configure Your First Model Provider"
            description="Supports OpenAI, Anthropic, Google Gemini, DeepSeek, Ollama, OpenAI-compatible APIs, and OAuth."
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
            <View class="flex-row gap-2">
              <Button
                variant="outline"
                size="sm"
                label="Skip to Chat"
                onPress={() => onboardingRequired.set(false)}
              />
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
                    onboardingRequired.set(false)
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
