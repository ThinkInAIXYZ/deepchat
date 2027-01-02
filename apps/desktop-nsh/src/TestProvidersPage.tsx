import { mount, signal, Text, View } from 'nsh'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import { coreStatus } from './api'
import { setDeepchatBridge } from './api/clients/core'
import { ProvidersPage } from './features/settings/pages/ProvidersPage'
import { catalogLoaded, providerSummaries } from './stores/modelCatalogStore'
import { Button } from './ui'

const providers = [
  'first',
  'aiapi-network',
  'tokendance',
  'catalog-status',
  'refreshed-catalog'
].map((id) => ({
  id,
  name: id,
  apiType: 'openai-completions',
  baseUrl: `https://example.com/${id}`,
  customHeaders: { 'X-Provider': id },
  rateLimit: { enabled: true, qpsLimit: 21 },
  enable: false,
  models: []
}))
const updated = signal('')
const statusHistory = signal('')
const catalogReads = signal(0)
const catalogStatusMap: Record<string, boolean> = { 'db-enabled': true }
let loadFields!: () => void
let loadModels!: () => void
let finishSave!: () => void
const fields = new Promise<void>((resolve) => {
  loadFields = resolve
})
const models = new Promise<void>((resolve) => {
  loadModels = resolve
})
const pendingSave = new Promise<void>((resolve) => {
  finishSave = resolve
})
let firstRead = true
let saveState: 'idle' | 'saving' | 'saved' = 'idle'

setDeepchatBridge({
  invoke: (async (
    route: string,
    input: { providerId: string; modelId: string; enabled?: boolean }
  ) => {
    switch (route) {
      case 'providers.list':
        if (!firstRead) await fields
        firstRead = false
        // Hold reads made during the save until its credential refresh starts.
        if (saveState === 'saving') await models
        if (saveState === 'saved') loadModels()
        return { providers }
      case 'providers.updateRateLimit':
        saveState = 'saving'
        await pendingSave
        saveState = 'saved'
        return {}
      case 'providers.listSummaries':
        return { providers }
      case 'onboarding.getState':
        return { state: { status: 'completed', lastActiveAt: 0, steps: [] } }
      case 'models.getProviderCatalog':
        if (input.providerId === 'catalog-status') {
          catalogReads.update((n) => n + 1)
          return {
            catalog: {
              providerModels: [],
              customModels: [
                { id: 'custom-one', name: 'Custom One', enabled: true, isCustom: true }
              ],
              dbProviderModels: [
                { id: 'db-enabled', name: 'DB Enabled', enabled: false },
                { id: 'db-disabled', name: 'DB Disabled', enabled: false }
              ],
              modelStatusMap: { ...catalogStatusMap }
            }
          }
        }
        if (input.providerId === 'refreshed-catalog') {
          return {
            catalog: {
              providerModels: [
                { id: 'remote-one', name: 'Remote One', enabled: true },
                { id: 'shared-id', name: 'Base Shared', enabled: false }
              ],
              customModels: [
                { id: 'shared-id', name: 'Custom Shared', enabled: true, isCustom: true }
              ],
              dbProviderModels: [{ id: 'stale-db', name: 'Stale DB', enabled: false }],
              modelStatusMap: {}
            }
          }
        }
        if (input.providerId !== 'first') await models
        return { catalog: { dbProviderModels: [{ id: `${input.providerId}-model` }] } }
      case 'models.setStatus':
        if (input.providerId === 'catalog-status') {
          catalogStatusMap[input.modelId] = Boolean(input.enabled)
          statusHistory.update((prev) =>
            prev
              ? `${prev},${input.modelId}:${String(input.enabled)}`
              : `${input.modelId}:${String(input.enabled)}`
          )
        }
        updated.set(`${input.providerId}/${input.modelId}`)
    }
    return {}
  }) as DeepchatBridge['invoke'],
  on: () => () => {}
})
providerSummaries.set(providers)
coreStatus.set({ state: 'ready', pid: 1, socketPath: null, userDataPath: null, error: null })
catalogLoaded.set(true)
mount(() => (
  <View class="flex-1">
    <Button testID="load-fields" label="Load fields" onPress={() => loadFields()} />
    <Button testID="finish-save" label="Finish save" onPress={() => finishSave()} />
    <Text>{updated()}</Text>
    <Text testID="status-history">{statusHistory()}</Text>
    <Text testID="catalog-reads">{`reads:${catalogReads()}`}</Text>
    <ProvidersPage />
  </View>
))
