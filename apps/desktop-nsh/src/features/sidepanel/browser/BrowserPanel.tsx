import { Image, signal, Text, View, WebView } from 'nsh'
import { coreStatus, createBrowserClient } from '../../../api'
import { activeSessionId } from '../../../stores/sessionStore'
import { Badge, Button, EmptyState, Input, pushToast, Tabs } from '../../../ui'

export function BrowserPanel() {
  const mode = signal<'cdp' | 'webview'>('cdp')
  const urlDraft = signal('https://nsh.dev')
  const activeUrl = signal('https://nsh.dev')
  const cdpFrameDataUri = signal<string | null>(null)
  const cdpPaused = signal(false)
  const loading = signal(false)

  const navigate = async () => {
    const target = urlDraft().trim()
    if (!/^https?:\/\//i.test(target)) {
      pushToast({ title: 'Enter a valid http:// or https:// URL', tone: 'warning' })
      return
    }
    activeUrl.set(target)
    if (mode() === 'cdp' && coreStatus().state === 'ready') {
      const sid = activeSessionId() ?? 'default'
      loading.set(true)
      try {
        const client = createBrowserClient()
        const status = await client.loadUrl(sid, target)
        if (status.page?.url) {
          activeUrl.set(status.page.url)
        }
        await client.setPreviewMode(sid, cdpPaused() ? 'stopped' : 'capturing').catch(() => {})
      } catch (err) {
        pushToast({
          title: 'External CDP navigation failed',
          description: err instanceof Error ? err.message : String(err),
          tone: 'error'
        })
      } finally {
        loading.set(false)
      }
    }
  }

  return (
    <View testID="external-browser-panel" class="flex-1 bg-background">
      <View class="p-2 border-b border-border bg-card gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <Tabs
            value={mode()}
            onChange={(id) => mode.set(id as 'cdp' | 'webview')}
            items={[
              { id: 'cdp', label: 'External CDP', icon: 'globe' },
              { id: 'webview', label: 'Quick WebView', icon: 'eye' }
            ]}
          />
          <Badge label="Zero Bundled Chromium" variant="outline" />
        </View>

        <View class="flex-row items-center gap-1.5">
          <View class="flex-1">
            <Input
              testID="browser-url-input"
              value={urlDraft()}
              placeholder="https://example.com"
              onChange={(v) => urlDraft.set(v)}
              onSubmit={() => void navigate()}
            />
          </View>
          <Button
            testID="browser-go-btn"
            variant="primary"
            size="sm"
            label="Go"
            loading={loading()}
            onPress={() => void navigate()}
          />
          <If when={mode() === 'cdp'}>
            <Button
              variant={cdpPaused() ? 'secondary' : 'outline'}
              size="sm"
              label={cdpPaused() ? 'Resume' : 'Pause'}
              onPress={() => cdpPaused.update((v) => !v)}
            />
          </If>
        </View>
      </View>

      <If when={mode() === 'cdp'}>
        <View class="flex-1 items-center justify-center p-4">
          <If when={cdpFrameDataUri()}>
            {(src) => <Image src={src()} style={{ width: 380, height: 260 }} />}
          </If>
          <If when={!cdpFrameDataUri()}>
            <EmptyState
              icon="globe"
              title="External Chrome / Edge CDP Ready"
              description="Agent browser automation connects over standard CDP to your installed Chrome/Edge with an isolated user-data-dir."
            />
          </If>
        </View>
      </If>

      <If when={mode() === 'webview'}>
        <View class="flex-1">
          <View class="px-3 py-1 bg-muted border-b border-border">
            <Text class="text-xs text-muted-foreground truncate">{activeUrl()}</Text>
          </View>
          <WebView src={activeUrl()} incognito class="flex-1" />
        </View>
      </If>
    </View>
  )
}
