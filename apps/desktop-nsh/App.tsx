import { mount, Scroll, signal, Text, View } from 'nsh'
import { Window } from 'nsh/desktop'
import { availableLocales, t } from 'nsh/i18n'
import {
  applyLocalePreference,
  applyThemePreference,
  currentLocale,
  themePreference,
  type ThemePreference
} from './src/stores/app'
import {
  Badge,
  Button,
  Checkbox,
  CommandPalette,
  ConfirmDialog,
  EmptyState,
  InlineError,
  Input,
  pushToast,
  RadioGroup,
  SectionCard,
  Select,
  Slider,
  StatusPill,
  Tabs,
  TextArea,
  ToastViewport,
  ToggleRow
} from './src/ui'
import {
  createSessionClient,
  installNshApiBridge,
  MediaBridge,
  SandboxServer,
  SecretMigration,
  validateSampleSharedContract
} from './src/api'

export function App() {
  const activeTab = signal('overview')
  const toggleOn = signal(true)
  const checkOn = signal(false)
  const sliderVal = signal(40)
  const inputVal = signal('')
  const confirmOpen = signal(false)
  const paletteOpen = signal(false)
  const contractStatus = signal('unverified')
  const nativeStatus = signal('unverified')

  const verifyContract = () => {
    const res = validateSampleSharedContract()
    contractStatus.set(`${res.locale}:${res.direction}`)
  }

  const verifyNativeBridge = () => {
    installNshApiBridge()
    const client = createSessionClient()
    const origin = SandboxServer.origin()
    const reg = JSON.parse(
      SandboxServer.registerView('smoke-1', 'html', '<p>sandbox</p>', null)
    ) as { url?: string }
    SandboxServer.unregisterView('smoke-1')
    const userData = MediaBridge.defaultUserDataDir()
    const mig = JSON.parse(SecretMigration.inspectStatus(null)) as { backend?: string }
    const ok =
      typeof client.listLightweight === 'function' &&
      origin.startsWith('http://127.0.0.1:') &&
      Boolean(reg.url?.startsWith(origin)) &&
      userData.includes('DeepChat') &&
      Boolean(mig.backend)
    nativeStatus.set(ok ? 'native:ok' : 'native:failed')
  }

  return (
    <Window id="main" title="DeepChat">
      <View class="flex-1 bg-background">
        <Scroll class="flex-1">
          <View class="p-6 gap-4 max-w-3xl">
            <View class="flex-row items-center justify-between">
              <View class="gap-1">
                <Text class="text-xl font-semibold text-foreground">DeepChat NSH</Text>
                <Text testID="i18n-sample" class="text-xs text-muted-foreground">
                  {t('common.loading')}
                </Text>
              </View>
              <StatusPill status="connected" label={`${availableLocales().length} locales`} />
            </View>

            <Tabs
              value={activeTab()}
              items={[
                { id: 'overview', label: 'Overview', icon: 'home' },
                { id: 'controls', label: 'Controls', icon: 'sliders' }
              ]}
              onChange={(id) => activeTab.set(id)}
            />

            <SectionCard
              title="Theme & Language"
              description="Single-source theme.json and 24 locales"
            >
              <View class="flex-row gap-2">
                <Button
                  testID="theme-dark-btn"
                  variant={themePreference() === 'dark' ? 'primary' : 'outline'}
                  size="sm"
                  icon="moon"
                  label="Dark"
                  onPress={() => applyThemePreference('dark')}
                />
                <Button
                  testID="theme-light-btn"
                  variant={themePreference() === 'light' ? 'primary' : 'outline'}
                  size="sm"
                  icon="sun"
                  label="Light"
                  onPress={() => applyThemePreference('light')}
                />
                <Button
                  testID="locale-zh-btn"
                  variant={currentLocale() === 'zh-CN' ? 'primary' : 'outline'}
                  size="sm"
                  label="中文"
                  onPress={() => applyLocalePreference('zh-CN')}
                />
                <Button
                  testID="locale-ar-btn"
                  variant={currentLocale() === 'ar-SA' ? 'primary' : 'outline'}
                  size="sm"
                  label="العربية"
                  onPress={() => applyLocalePreference('ar-SA')}
                />
                <Button
                  testID="locale-en-btn"
                  variant={currentLocale() === 'en-US' ? 'primary' : 'outline'}
                  size="sm"
                  label="English"
                  onPress={() => applyLocalePreference('en-US')}
                />
              </View>
              <RadioGroup
                axis="horizontal"
                value={themePreference()}
                options={[
                  { value: 'system', label: 'System' },
                  { value: 'light', label: 'Light' },
                  { value: 'dark', label: 'Dark' }
                ]}
                onChange={(v) => applyThemePreference(v as ThemePreference)}
              />
            </SectionCard>

            <SectionCard title="dc-ui-nsh Primitives">
              <ToggleRow
                testID="sample-switch"
                label="Streaming Markdown"
                description="Native TextView with math and syntax highlight"
                checked={toggleOn()}
                onChange={(checked) => toggleOn.set(checked)}
              />
              <Text testID="switch-state" class="text-xs text-muted-foreground">
                {toggleOn() ? 'switch:on' : 'switch:off'}
              </Text>
              <Checkbox
                label="Remember choice"
                checked={checkOn()}
                onChange={(checked) => checkOn.set(checked)}
              />
              <Input
                testID="sample-input"
                label="Model ID"
                value={inputVal()}
                placeholder="gpt-5"
                onChange={(v) => inputVal.set(v)}
              />
              <TextArea placeholder="System prompt" minHeight={64} />
              <Select
                label="Provider"
                value="openai"
                items={[
                  { value: 'openai', title: 'OpenAI' },
                  { value: 'anthropic', title: 'Anthropic' },
                  { value: 'gemini', title: 'Google Gemini' }
                ]}
              />
              <Slider
                label="Temperature"
                showValue
                value={sliderVal()}
                min={0}
                max={100}
                onChange={(v) => sliderVal.set(v)}
              />
              <View class="flex-row gap-2">
                <Button
                  testID="open-confirm-btn"
                  variant="destructive"
                  size="sm"
                  label="Confirm Dialog"
                  onPress={() => confirmOpen.set(true)}
                />
                <Button
                  testID="push-toast-btn"
                  variant="secondary"
                  size="sm"
                  label="Push Toast"
                  onPress={() => pushToast({ title: 'Saved', tone: 'success' })}
                />
                <Button
                  testID="open-palette-btn"
                  variant="outline"
                  size="sm"
                  icon="command"
                  label="Palette"
                  onPress={() => paletteOpen.set(true)}
                />
                <Button
                  testID="verify-zod-btn"
                  variant="primary"
                  size="sm"
                  label="Verify Zod"
                  onPress={verifyContract}
                />
                <Button
                  testID="verify-native-btn"
                  variant="secondary"
                  size="sm"
                  label="Verify Native"
                  onPress={verifyNativeBridge}
                />
              </View>
              <Text testID="zod-status" class="text-xs text-muted-foreground">
                {contractStatus()}
              </Text>
              <Text testID="native-status" class="text-xs text-muted-foreground">
                {nativeStatus()}
              </Text>
              <View class="flex-row gap-2">
                <Badge label="NSH 0.10" variant="info" />
                <Badge label="Ready" variant="success" />
              </View>
              <InlineError
                message="Sample recoverable notice"
                retryLabel="Retry"
                onRetry={() => {}}
              />
              <EmptyState
                icon="sparkles"
                title="Ready for M04"
                description="dc-ui-nsh foundation"
              />
            </SectionCard>
          </View>
        </Scroll>

        <ConfirmDialog
          open={confirmOpen()}
          testID="sample-confirm-dialog"
          title="Delete session?"
          description="This action cannot be undone."
          destructive
          onConfirm={() => confirmOpen.set(false)}
          onCancel={() => confirmOpen.set(false)}
        />

        <CommandPalette
          open={paletteOpen()}
          testID="sample-command-palette"
          items={[
            { id: 'new-chat', label: 'New Chat', shortcut: '⌘N' },
            { id: 'settings', label: 'Open Settings', shortcut: '⌘,' }
          ]}
          onSelect={(id) => pushToast({ title: `Selected ${id}`, tone: 'info' })}
          onClose={() => paletteOpen.set(false)}
        />

        <ToastViewport />
      </View>
    </Window>
  )
}

mount(() => <App />)
