import { effect, openUrl, Scroll, signal, Text, token, View } from 'nsh'
import { coreStatus, createMcpClient } from '../../api'
import { Badge, Button, Icon, InlineError, Input, pushToast, Spinner, tr } from '../../ui'

interface MarketServerItem {
  uuid: string
  created_at: string
  updated_at: string
  name: string
  author_name: string
  title: string
  description: string
  content?: string
  server_key: string
  config_name?: string
  server_url?: string
}

export interface McpBuiltinMarketProps {
  mcpEnabled: boolean
  onBack: () => void
  onInstalled?: (serverKey: string) => void
}

/**
 * Embedded built-in MCP Market view matching Electron's `McpBuiltinMarket.vue`.
 * Clearly separates MCP disabled notice, Core/network errors, empty catalog, and search empty states.
 */
export function McpBuiltinMarket(props: McpBuiltinMarketProps) {
  const items = signal<MarketServerItem[]>([])
  const searchQuery = signal('')
  const page = signal(1)
  const loading = signal(false)
  const hasMore = signal(true)
  const loadError = signal<string | null>(null)
  const installedKeys = signal<Record<string, boolean>>({})
  const installingKeys = signal<Record<string, boolean>>({})
  const installErrors = signal<Record<string, string>>({})

  const apiKeyInput = signal('')
  const apiKeyLoading = signal(false)
  const apiKeySaving = signal(false)
  const apiKeyError = signal<string | null>(null)

  const PAGE_LIMIT = 20
  let initialized = false

  const loadApiKey = async () => {
    if (coreStatus().state !== 'ready') return
    apiKeyLoading.set(true)
    apiKeyError.set(null)
    try {
      const key = await createMcpClient().getMcpRouterApiKey()
      apiKeyInput.set(key || '')
    } catch (error) {
      apiKeyError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      apiKeyLoading.set(false)
    }
  }

  const handleSaveApiKey = async () => {
    if (apiKeySaving() || coreStatus().state !== 'ready') return
    apiKeySaving.set(true)
    apiKeyError.set(null)
    try {
      await createMcpClient().setMcpRouterApiKey(apiKeyInput().trim())
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      apiKeyError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      apiKeySaving.set(false)
    }
  }

  const fetchPage = async (reset = false) => {
    if (loading()) return
    if (coreStatus().state !== 'ready') {
      loadError.set(tr('common.error.requestFailed'))
      hasMore.set(false)
      return
    }
    if (!reset && !hasMore()) return

    const nextPage = reset ? 1 : page()
    loading.set(true)
    loadError.set(null)
    try {
      const client = createMcpClient()
      const data = await client.listMcpRouterServers(nextPage, PAGE_LIMIT)
      const list = Array.isArray(data?.servers) ? data.servers : []
      if (reset) {
        items.set(list)
      } else {
        const seen = new Set(items().map((entry) => entry.uuid))
        items.update((prev) => [...prev, ...list.filter((entry) => !seen.has(entry.uuid))])
      }
      if (list.length > 0) {
        const sourceIds = Array.from(new Set(list.map((entry) => entry.server_key)))
        const installed = await client
          .listInstalledServerIds('mcprouter', sourceIds)
          .catch(() => [] as string[])
        if (installed.length > 0) {
          installedKeys.update((map) => {
            const next = { ...map }
            for (const id of installed) next[id] = true
            return next
          })
        }
      }
      page.set(nextPage + 1)
      hasMore.set(list.length >= PAGE_LIMIT)
    } catch (error) {
      loadError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      loading.set(false)
    }
  }

  const handleInstall = async (item: MarketServerItem) => {
    if (installingKeys()[item.server_key] || installedKeys()[item.server_key]) return
    if (coreStatus().state !== 'ready') {
      installErrors.update((m) => ({ ...m, [item.server_key]: tr('common.error.requestFailed') }))
      return
    }
    if (!apiKeyInput().trim()) {
      apiKeyError.set(tr('mcp.market.apiKeyRequiredDesc'))
      return
    }
    apiKeyError.set(null)
    installErrors.update((m) => {
      if (!(item.server_key in m)) return m
      const next = { ...m }
      delete next[item.server_key]
      return next
    })
    installingKeys.update((m) => ({ ...m, [item.server_key]: true }))
    try {
      const client = createMcpClient()
      await client.setMcpRouterApiKey(apiKeyInput().trim())
      const ok = await client.installMcpRouterServer(item.server_key)
      if (ok) {
        installedKeys.update((m) => ({ ...m, [item.server_key]: true }))
        props.onInstalled?.(item.server_key)
        pushToast({
          title: tr('mcp.market.installSuccess'),
          description: item.title,
          tone: 'success',
          durationMs: 2000
        })
      } else {
        installErrors.update((m) => ({ ...m, [item.server_key]: tr('mcp.market.installFailed') }))
      }
    } catch (error) {
      installErrors.update((m) => ({
        ...m,
        [item.server_key]: error instanceof Error ? error.message : tr('mcp.market.installFailed')
      }))
    } finally {
      installingKeys.update((m) => {
        if (!(item.server_key in m)) return m
        const next = { ...m }
        delete next[item.server_key]
        return next
      })
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !initialized) {
      initialized = true
      queueMicrotask(() => {
        void loadApiKey()
        void fetchPage(true)
      })
    } else if (!ready && !initialized) {
      initialized = true
      queueMicrotask(() => {
        loadError.set(tr('common.error.requestFailed'))
        hasMore.set(false)
      })
    }
  })

  const filteredItems = () => {
    const q = searchQuery().trim().toLowerCase()
    if (!q) return items()
    return items().filter(
      (item) =>
        item.title.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q) ||
        item.server_key.toLowerCase().includes(q) ||
        item.author_name.toLowerCase().includes(q)
    )
  }

  return (
    <View testID="mcp-builtin-market" class="flex-1 bg-background">
      <View class="px-5 py-3.5 border-b border-border flex-row items-center justify-between gap-3">
        <View class="flex-row items-center gap-3 flex-1 min-w-0">
          <Button
            testID="mcp-market-back-btn"
            variant="outline"
            size="sm"
            icon="arrow-left"
            label={tr('common.back')}
            onPress={props.onBack}
          />
          <View class="flex-1 min-w-0">
            <Text class="text-base font-semibold text-foreground truncate">
              {tr('mcp.market.builtinTitle')}
            </Text>
            <Button
              variant="ghost"
              size="sm"
              icon="external-link"
              label={tr('mcp.market.poweredBy')}
              onPress={() => void openUrl('https://mcprouter.co/')}
            />
          </View>
        </View>

        <View class="flex-row items-center gap-2 shrink-0">
          <Input
            testID="mcp-market-apikey-input"
            value={apiKeyInput()}
            masked
            readonly={apiKeyLoading() || apiKeySaving()}
            placeholder={tr('mcp.market.apiKeyPlaceholder')}
            style={{ width: 210 }}
            onChange={(v) => {
              apiKeyInput.set(v)
              apiKeyError.set(null)
            }}
          />
          <Button
            testID="mcp-market-save-key-btn"
            variant="primary"
            size="sm"
            icon="save"
            label={tr('common.save')}
            loading={apiKeySaving()}
            disabled={apiKeyLoading() || coreStatus().state !== 'ready'}
            onPress={() => void handleSaveApiKey()}
          />
        </View>
      </View>

      <View class="px-5 py-2.5 border-b border-border gap-2 bg-sidebar/30">
        <View class="flex-row items-center justify-between gap-3 flex-wrap">
          <View class="flex-row items-center gap-1.5 flex-wrap flex-1 min-w-0">
            <Text class="text-xs text-muted-foreground">{tr('mcp.market.keyHelpText')}</Text>
            <Button
              variant="ghost"
              size="sm"
              label={tr('mcp.market.keyGuide')}
              onPress={() => void openUrl('https://mcprouter.co/settings/keys')}
            />
            <Text class="text-xs text-muted-foreground">{tr('mcp.market.keyHelpEnd')}</Text>
          </View>
          <View class="flex-row items-center gap-2">
            <Input
              testID="mcp-market-search-input"
              value={searchQuery()}
              placeholder={tr('settings.mcp.center.searchPlaceholder')}
              style={{ width: 200 }}
              onChange={(v) => searchQuery.set(v)}
            />
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label={tr('mcp.tools.refresh')}
              loading={loading()}
              onPress={() => {
                hasMore.set(true)
                void fetchPage(true)
              }}
            />
          </View>
        </View>

        <If when={!props.mcpEnabled}>
          <View
            testID="mcp-market-disabled-notice"
            class="rounded-md border border-warning bg-warning-bg px-3 py-2 flex-row items-center gap-2"
          >
            <Icon name="alert-circle" size={14} color={token('warning')} />
            <Text class="text-xs text-foreground flex-1">{tr('settings.mcp.enableToAccess')}</Text>
          </View>
        </If>

        <If when={Boolean(apiKeyError())}>
          <InlineError message={apiKeyError()!} />
        </If>
      </View>

      <Scroll class="flex-1">
        <View class="p-5 gap-3">
          <If when={Boolean(loadError()) && !loading() && items().length === 0}>
            <View
              testID="mcp-market-error"
              class="rounded-xl border border-destructive/40 bg-card p-6 items-center gap-2.5"
            >
              <Icon name="alert-circle" size={24} color={token('destructive')} />
              <Text class="text-sm font-medium text-foreground">
                {tr('common.error.operationFailed')}
              </Text>
              <Text class="text-xs text-muted-foreground text-center">{loadError()}</Text>
              <Button
                testID="mcp-market-retry-btn"
                variant="outline"
                size="sm"
                icon="refresh-cw"
                label={tr('common.retry')}
                onPress={() => {
                  hasMore.set(true)
                  void fetchPage(true)
                }}
              />
            </View>
          </If>

          <If when={!loading() && !loadError() && items().length === 0}>
            <View
              testID="mcp-market-empty"
              class="rounded-xl border border-border bg-card p-8 items-center gap-2"
            >
              <Icon name="server" size={24} color={token('muted-foreground')} />
              <Text class="text-sm text-muted-foreground">{tr('mcp.market.empty')}</Text>
            </View>
          </If>

          <If when={items().length > 0 && filteredItems().length === 0}>
            <View class="rounded-xl border border-border bg-card p-6 items-center gap-2">
              <Text class="text-xs text-muted-foreground">
                {tr('settings.mcp.center.noResults')}
              </Text>
            </View>
          </If>

          <View class="gap-2.5">
            <Each of={filteredItems()}>
              {(item) => {
                const isInstalled = () => Boolean(installedKeys()[item().server_key])
                const isInstalling = () => Boolean(installingKeys()[item().server_key])
                const itemErr = () => installErrors()[item().server_key] ?? null
                return (
                  <View
                    testID={`mcp-market-item-${item().server_key}`}
                    class="rounded-xl border border-border bg-card p-3.5 gap-2"
                  >
                    <View class="flex-row items-start justify-between gap-3">
                      <View class="flex-1 min-w-0 gap-1">
                        <View class="flex-row items-center gap-2 flex-wrap">
                          <Text class="text-sm font-semibold text-foreground">{item().title}</Text>
                          <Badge label={item().server_key} variant="outline" />
                          <If when={Boolean(item().author_name)}>
                            <Text class="text-xs text-muted-foreground">{item().author_name}</Text>
                          </If>
                        </View>
                        <Text class="text-xs text-muted-foreground">{item().description}</Text>
                      </View>
                      <Button
                        variant={isInstalled() ? 'secondary' : 'outline'}
                        size="sm"
                        icon={isInstalled() ? 'check' : 'download'}
                        label={
                          isInstalling()
                            ? tr('common.loading')
                            : isInstalled()
                              ? tr('mcp.market.installed')
                              : tr('mcp.market.install')
                        }
                        loading={isInstalling()}
                        disabled={isInstalled() || coreStatus().state !== 'ready'}
                        onPress={() => void handleInstall(item())}
                      />
                    </View>
                    <If when={Boolean(itemErr())}>
                      <InlineError message={itemErr()!} />
                    </If>
                  </View>
                )
              }}
            </Each>
          </View>

          <If when={loading()}>
            <View class="py-4 flex-row items-center justify-center gap-2">
              <Spinner size={16} color={token('muted-foreground')} />
              <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
            </View>
          </If>

          <If when={Boolean(loadError()) && !loading() && items().length > 0}>
            <View class="flex-row items-center justify-between gap-2 rounded-lg border border-destructive/40 px-3 py-2">
              <Text class="text-xs text-destructive flex-1">{loadError()}</Text>
              <Button
                variant="outline"
                size="sm"
                icon="refresh-cw"
                label={tr('common.retry')}
                onPress={() => void fetchPage(false)}
              />
            </View>
          </If>

          <If when={!loading() && !loadError() && hasMore() && items().length > 0}>
            <View class="items-center py-2">
              <Button
                variant="outline"
                size="sm"
                label={tr('mcp.market.loadMore')}
                onPress={() => void fetchPage(false)}
              />
            </View>
          </If>

          <If when={!loading() && !loadError() && !hasMore() && items().length > 0}>
            <Text class="py-3 text-center text-xs text-muted-foreground">
              {tr('mcp.market.noMore')}
            </Text>
          </If>
        </View>
      </Scroll>
    </View>
  )
}
