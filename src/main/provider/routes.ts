import type { ProviderSettingsPort } from '@/provider/settings'
import type { MODEL_META } from '@shared/types/provider'
import type { OAuthServicePort } from '@shared/types/oauth'
import type { AcpProviderAdminPort } from '@/provider/ports'
import {
  configGetAwsBedrockCredentialRoute,
  configGetAzureApiVersionRoute,
  configGetGeminiSafetyRoute,
  configGetVoiceAiConfigRoute,
  configRefreshProviderDbRoute,
  configSetAwsBedrockCredentialRoute,
  configSetAzureApiVersionRoute,
  configSetGeminiSafetyRoute,
  configUpdateVoiceAiConfigRoute,
  modelsAddCustomRoute,
  modelsExportConfigsRoute,
  modelsGetCapabilitiesRoute,
  modelsGetConfigRoute,
  modelsGetProviderCatalogRoute,
  modelsGetProviderConfigsRoute,
  modelsHasUserConfigRoute,
  modelsImportConfigsRoute,
  modelsListRuntimeRoute,
  modelsRemoveCustomRoute,
  modelsResetConfigRoute,
  modelsSaveCustomRoute,
  modelsSetBatchStatusRoute,
  modelsSetConfigRoute,
  modelsSetStatusRoute,
  modelsTranscribeAudioRoute,
  modelsUpdateCustomRoute,
  oauthGithubCopilotStartDeviceFlowLoginRoute,
  oauthGithubCopilotStartLoginRoute,
  oauthChatGPTCancelLoginRoute,
  oauthChatGPTDismissNoticeRoute,
  oauthChatGPTGetStatusRoute,
  oauthChatGPTLogoutRoute,
  oauthChatGPTReopenBrowserRoute,
  oauthChatGPTStartLoginRoute,
  oauthTokenDanceConnectRoute,
  oauthTokenDanceCancelConnectRoute,
  oauthTraceEngineBeginConnectRoute,
  oauthTraceEngineCancelConnectRoute,
  oauthTraceEngineFinishConnectRoute,
  oauthXaiGrokCancelLoginRoute,
  oauthXaiGrokGetStatusRoute,
  oauthXaiGrokLogoutRoute,
  oauthXaiGrokStartDeviceLoginRoute,
  providersAddRoute,
  providersCatalogEnsureFreshRoute,
  providersCatalogGetRoute,
  providersCatalogListRoute,
  providersCatalogRefreshRoute,
  providersValidateDraftRoute,
  providersGetAcpProcessConfigOptionsRoute,
  providersGetEmbeddingDimensionsRoute,
  providersGetKeyStatusRoute,
  providersGetRateLimitStatusRoute,
  providersImportApplyRoute,
  providersImportScanRoute,
  providersListDefaultsRoute,
  providersListModelsRoute,
  providersListOllamaModelsRoute,
  providersListOllamaRunningModelsRoute,
  providersListRoute,
  providersListSummariesRoute,
  providersPullOllamaModelRoute,
  providersRefreshModelsRoute,
  providersRemoveRoute,
  providersReorderRoute,
  providersRunAcpDebugActionRoute,
  providersSetByIdRoute,
  providersSyncModelScopeMcpServersRoute,
  providersTestConnectionRoute,
  providersUpdateRoute,
  providersUpdateRateLimitRoute,
  providersWarmupAcpProcessRoute,
  type SettingsActivityInput
} from '@shared/contracts/routes'
import {
  createRouteMap,
  routeEntry,
  projectJsonRouteOutput,
  requireRendererCaller,
  type DeepchatRouteMap
} from '@/routes/routeRegistry'
import type { ProviderImportService } from './providerImportService'
import { ProviderService, type ProviderQueryScheduler } from './providerService'
import type { ProviderRuntime } from '.'
import { CliRequestError } from '@/cli/errors'
import { isProviderDbBackedProvider } from './providerRegistry'

export function createProviderRoutes(deps: {
  providerSettings: ProviderSettingsPort
  providerRuntime: ProviderRuntime
  acpProviderAdminPort: AcpProviderAdminPort
  providerImportService: ProviderImportService
  oauthService: OAuthServicePort
  scheduler: ProviderQueryScheduler
  recordSettingsActivity(input: SettingsActivityInput): Promise<unknown>
}): DeepchatRouteMap {
  const {
    providerSettings,
    providerRuntime,
    acpProviderAdminPort,
    providerImportService,
    oauthService,
    scheduler
  } = deps
  const providerService = new ProviderService({
    providerCatalogPort: {
      getProviderModels: (providerId) => providerSettings.getProviderModels(providerId) ?? [],
      getCustomModels: (providerId) => providerSettings.getCustomModels(providerId) ?? []
    },
    providerExecutionPort: {
      testConnection: async (providerId, modelId) =>
        await providerRuntime.check(providerId, modelId)
    },
    scheduler
  })

  const recordActivity = (input: SettingsActivityInput): void => {
    void deps.recordSettingsActivity(input).catch((error) => {
      console.warn('[SettingsActivity] Failed to record provider activity:', error)
    })
  }

  const toProviderSummary = (
    provider: ReturnType<typeof providerSettings.getProviders>[number]
  ) => {
    const {
      models: _models,
      customModels: _customModels,
      enabledModels: _enabledModels,
      disabledModels: _disabledModels,
      ...summary
    } = provider
    return summary
  }

  return createRouteMap([
    routeEntry(configRefreshProviderDbRoute, async (rawInput) => {
      const input = configRefreshProviderDbRoute.input.parse(rawInput)
      return configRefreshProviderDbRoute.output.parse({
        result: await providerSettings.refreshProviderDb(input.force ?? false)
      })
    }),
    routeEntry(configGetVoiceAiConfigRoute, async (rawInput) => {
      configGetVoiceAiConfigRoute.input.parse(rawInput)
      return configGetVoiceAiConfigRoute.output.parse({
        config: providerSettings.getVoiceAiConfig()
      })
    }),
    routeEntry(configUpdateVoiceAiConfigRoute, async (rawInput) => {
      const input = configUpdateVoiceAiConfigRoute.input.parse(rawInput)
      return configUpdateVoiceAiConfigRoute.output.parse({
        config: providerSettings.setVoiceAiConfig(input.updates)
      })
    }),
    routeEntry(configGetGeminiSafetyRoute, async (rawInput) => {
      const input = configGetGeminiSafetyRoute.input.parse(rawInput)
      return configGetGeminiSafetyRoute.output.parse({
        value: providerSettings.getGeminiSafety(input.key)
      })
    }),
    routeEntry(configSetGeminiSafetyRoute, async (rawInput) => {
      const input = configSetGeminiSafetyRoute.input.parse(rawInput)
      providerSettings.setGeminiSafety(input.key, input.value)
      return configSetGeminiSafetyRoute.output.parse({
        value: providerSettings.getGeminiSafety(input.key)
      })
    }),
    routeEntry(configGetAzureApiVersionRoute, async (rawInput) => {
      configGetAzureApiVersionRoute.input.parse(rawInput)
      return configGetAzureApiVersionRoute.output.parse({
        version: providerSettings.getAzureApiVersion() || '2024-02-01'
      })
    }),
    routeEntry(configSetAzureApiVersionRoute, async (rawInput) => {
      const input = configSetAzureApiVersionRoute.input.parse(rawInput)
      providerSettings.setAzureApiVersion(input.version)
      return configSetAzureApiVersionRoute.output.parse({
        version: providerSettings.getAzureApiVersion() || '2024-02-01'
      })
    }),
    routeEntry(configGetAwsBedrockCredentialRoute, async (rawInput) => {
      configGetAwsBedrockCredentialRoute.input.parse(rawInput)
      return configGetAwsBedrockCredentialRoute.output.parse({
        value: providerSettings.getAwsBedrockCredential()
      })
    }),
    routeEntry(configSetAwsBedrockCredentialRoute, async (rawInput) => {
      const input = configSetAwsBedrockCredentialRoute.input.parse(rawInput)
      providerSettings.setAwsBedrockCredential(input.credential)
      return configSetAwsBedrockCredentialRoute.output.parse({
        value: providerSettings.getAwsBedrockCredential()
      })
    }),
    routeEntry(providersListRoute, async (rawInput) => {
      providersListRoute.input.parse(rawInput)
      return providersListRoute.output.parse({ providers: providerSettings.getProviders() })
    }),
    routeEntry(providersListSummariesRoute, async (rawInput) => {
      providersListSummariesRoute.input.parse(rawInput)
      return providersListSummariesRoute.output.parse({
        providers: providerSettings.getProviders().map(toProviderSummary)
      })
    }),
    routeEntry(providersListDefaultsRoute, async (rawInput) => {
      providersListDefaultsRoute.input.parse(rawInput)
      return providersListDefaultsRoute.output.parse({
        providers: providerSettings.getDefaultProviders().map((provider) => ({
          ...provider,
          usesProviderDb: isProviderDbBackedProvider(provider.id)
        }))
      })
    }),
    routeEntry(providersSetByIdRoute, async (rawInput) => {
      const input = providersSetByIdRoute.input.parse(rawInput)
      providerRuntime.setProviderById(input.providerId, input.provider)
      return providersSetByIdRoute.output.parse({
        provider: providerSettings.getProviderById(input.providerId) ?? input.provider
      })
    }),
    [
      providersUpdateRoute.name,
      async (rawInput) => {
        const input = providersUpdateRoute.input.parse(rawInput)
        const requiresRebuild = providerRuntime.updateProviderAtomic(
          input.providerId,
          input.updates
        )
        const provider = providerSettings.getProviderById(input.providerId)
        const action =
          typeof input.updates.enable === 'boolean'
            ? input.updates.enable
              ? 'enabled'
              : 'disabled'
            : 'updated'
        const result = providersUpdateRoute.output.parse({ provider, requiresRebuild })
        recordActivity({
          category: 'provider',
          action,
          targetType: 'provider',
          targetId: input.providerId,
          targetLabel: provider?.name ?? input.providerId,
          routeName: 'settings-provider',
          routeParams: { providerId: input.providerId },
          summaryKey: 'settings.controlCenter.activity.providerUpdated',
          summaryParams: { name: provider?.name ?? input.providerId }
        })
        return result
      }
    ],
    [
      providersAddRoute.name,
      async (rawInput) => {
        const input = providersAddRoute.input.parse(rawInput)
        providerRuntime.addProviderAtomic(input.provider)
        const result = providersAddRoute.output.parse({
          provider: providerSettings.getProviderById(input.provider.id) ?? input.provider
        })
        recordActivity({
          category: 'provider',
          action: 'created',
          targetType: 'provider',
          targetId: input.provider.id,
          targetLabel: input.provider.name,
          routeName: 'settings-provider',
          routeParams: { providerId: input.provider.id },
          summaryKey: 'settings.controlCenter.activity.providerCreated',
          summaryParams: { name: input.provider.name }
        })
        return result
      }
    ],
    routeEntry(providersValidateDraftRoute, async (rawInput) => {
      const input = providersValidateDraftRoute.input.parse(rawInput)
      const result = await providerRuntime.validateDraft(input.provider, {
        loadModels: input.loadModels ?? true
      })
      return providersValidateDraftRoute.output.parse({
        isOk: result.isOk,
        errorMsg: result.errorMsg,
        models: result.models.map((model) => ({
          id: model.id,
          name: model.name,
          ...(model.type ? { type: model.type } : {})
        }))
      })
    }),
    [
      providersRemoveRoute.name,
      async (rawInput, context) => {
        const input = providersRemoveRoute.input.parse(rawInput)
        if (context.caller.kind === 'cli') {
          const provider = providerSettings.getProviderById(input.providerId)
          if (!provider) {
            throw new CliRequestError('not_found', 'Provider was not found', { httpStatus: 404 })
          }
          if (provider.custom !== true) {
            throw new CliRequestError('conflict', 'Built-in providers cannot be removed', {
              httpStatus: 409
            })
          }
        }
        providerRuntime.removeProviderAtomic(input.providerId)
        const result = providersRemoveRoute.output.parse({ removed: true })
        recordActivity({
          category: 'provider',
          action: 'removed',
          targetType: 'provider',
          targetId: input.providerId,
          targetLabel: input.providerId,
          routeName: 'settings-provider',
          summaryKey: 'settings.controlCenter.activity.providerRemoved',
          summaryParams: { name: input.providerId }
        })
        return result
      }
    ],
    routeEntry(providersReorderRoute, async (rawInput) => {
      const input = providersReorderRoute.input.parse(rawInput)
      providerRuntime.reorderProvidersAtomic(input.providers)
      return providersReorderRoute.output.parse({ providers: providerSettings.getProviders() })
    }),
    routeEntry(providersGetRateLimitStatusRoute, async (rawInput) => {
      const input = providersGetRateLimitStatusRoute.input.parse(rawInput)
      return providersGetRateLimitStatusRoute.output.parse({
        status: providerRuntime.getProviderRateLimitStatus(input.providerId)
      })
    }),
    routeEntry(providersGetKeyStatusRoute, async (rawInput) => {
      const input = providersGetKeyStatusRoute.input.parse(rawInput)
      return providersGetKeyStatusRoute.output.parse({
        status: await providerRuntime.getKeyStatus(input.providerId)
      })
    }),
    routeEntry(providersUpdateRateLimitRoute, async (rawInput) => {
      const input = providersUpdateRateLimitRoute.input.parse(rawInput)
      providerRuntime.updateProviderRateLimit(input.providerId, input.enabled, input.qpsLimit)
      return providersUpdateRateLimitRoute.output.parse({
        config: providerRuntime.getProviderRateLimitStatus(input.providerId).config
      })
    }),
    routeEntry(providersGetEmbeddingDimensionsRoute, async (rawInput) => {
      const input = providersGetEmbeddingDimensionsRoute.input.parse(rawInput)
      return providersGetEmbeddingDimensionsRoute.output.parse({
        result: await providerRuntime.getDimensions(input.providerId, input.modelId)
      })
    }),
    routeEntry(providersSyncModelScopeMcpServersRoute, async (rawInput) => {
      const input = providersSyncModelScopeMcpServersRoute.input.parse(rawInput)
      return providersSyncModelScopeMcpServersRoute.output.parse({
        result: await providerRuntime.syncModelScopeMcpServers(input.providerId, input.syncOptions)
      })
    }),
    routeEntry(providersRunAcpDebugActionRoute, async (rawInput, context) => {
      const input = providersRunAcpDebugActionRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return providersRunAcpDebugActionRoute.output.parse({
        result: await acpProviderAdminPort.runAcpDebugAction({
          ...input,
          webContentsId: caller.webContentsId
        })
      })
    }),
    [
      providersRefreshModelsRoute.name,
      async (rawInput) => {
        const input = providersRefreshModelsRoute.input.parse(rawInput)
        await providerRuntime.refreshModels(input.providerId)
        const provider = providerSettings.getProviderById(input.providerId)
        const result = providersRefreshModelsRoute.output.parse({ refreshed: true })
        recordActivity({
          category: 'provider',
          action: 'refreshed',
          targetType: 'provider',
          targetId: input.providerId,
          targetLabel: provider?.name ?? input.providerId,
          routeName: 'settings-provider',
          routeParams: { providerId: input.providerId },
          summaryKey: 'settings.controlCenter.activity.providerModelsRefreshed',
          summaryParams: { name: provider?.name ?? input.providerId }
        })
        return result
      }
    ],
    routeEntry(providersCatalogGetRoute, async (rawInput) => {
      const input = providersCatalogGetRoute.input.parse(rawInput)
      return providersCatalogGetRoute.output.parse({
        catalog: providerRuntime.getProviderCatalog(input.providerId)
      })
    }),
    routeEntry(providersCatalogListRoute, async (rawInput) => {
      const input = providersCatalogListRoute.input.parse(rawInput)
      return providersCatalogListRoute.output.parse({
        catalogs: providerRuntime.listProviderCatalogs(input.providerIds)
      })
    }),
    routeEntry(providersCatalogRefreshRoute, async (rawInput) => {
      const input = providersCatalogRefreshRoute.input.parse(rawInput)
      const result = await providerRuntime.refreshProviderCatalog(input.providerId, input.reason)
      const catalog = providerRuntime.getProviderCatalog(input.providerId)
      const provider = providerSettings.getProviderById(input.providerId)
      if (result.status !== 'failed' && result.status !== 'superseded') {
        recordActivity({
          category: 'provider',
          action: 'refreshed',
          targetType: 'provider',
          targetId: input.providerId,
          targetLabel: provider?.name ?? input.providerId,
          routeName: 'settings-provider',
          routeParams: { providerId: input.providerId },
          summaryKey: 'settings.controlCenter.activity.providerModelsRefreshed',
          summaryParams: { name: provider?.name ?? input.providerId }
        })
      }
      return providersCatalogRefreshRoute.output.parse({ result, catalog })
    }),
    routeEntry(providersCatalogEnsureFreshRoute, async (rawInput) => {
      const input = providersCatalogEnsureFreshRoute.input.parse(rawInput)
      return providersCatalogEnsureFreshRoute.output.parse({
        scheduled: providerRuntime.ensureProviderCatalogFresh(input.providerId)
      })
    }),
    routeEntry(providersListOllamaModelsRoute, async (rawInput) => {
      const input = providersListOllamaModelsRoute.input.parse(rawInput)
      return providersListOllamaModelsRoute.output.parse({
        models: await providerRuntime.listOllamaModels(input.providerId)
      })
    }),
    routeEntry(providersListOllamaRunningModelsRoute, async (rawInput) => {
      const input = providersListOllamaRunningModelsRoute.input.parse(rawInput)
      return providersListOllamaRunningModelsRoute.output.parse({
        models: await providerRuntime.listOllamaRunningModels(input.providerId)
      })
    }),
    routeEntry(providersPullOllamaModelRoute, async (rawInput) => {
      const input = providersPullOllamaModelRoute.input.parse(rawInput)
      return providersPullOllamaModelRoute.output.parse({
        success: await providerRuntime.pullOllamaModels(input.providerId, input.modelName)
      })
    }),
    routeEntry(providersWarmupAcpProcessRoute, async (rawInput) => {
      const input = providersWarmupAcpProcessRoute.input.parse(rawInput)
      await acpProviderAdminPort.warmupAcpProcess(input.agentId, input.workdir)
      return providersWarmupAcpProcessRoute.output.parse({ warmedUp: true })
    }),
    routeEntry(providersGetAcpProcessConfigOptionsRoute, async (rawInput) => {
      const input = providersGetAcpProcessConfigOptionsRoute.input.parse(rawInput)
      return providersGetAcpProcessConfigOptionsRoute.output.parse({
        state: await acpProviderAdminPort.getAcpProcessConfigOptions(input.agentId, input.workdir)
      })
    }),
    routeEntry(providersImportScanRoute, async (rawInput) => {
      providersImportScanRoute.input.parse(rawInput)
      return providersImportScanRoute.output.parse(await providerImportService.scan())
    }),
    routeEntry(providersImportApplyRoute, async (rawInput) => {
      const input = providersImportApplyRoute.input.parse(rawInput)
      return providersImportApplyRoute.output.parse(providerImportService.apply(input))
    }),
    routeEntry(providersListModelsRoute, async (rawInput) => {
      const input = providersListModelsRoute.input.parse(rawInput)
      return providersListModelsRoute.output.parse(
        await providerService.listModels(input.providerId)
      )
    }),
    routeEntry(providersTestConnectionRoute, async (rawInput) => {
      const input = providersTestConnectionRoute.input.parse(rawInput)
      return providersTestConnectionRoute.output.parse(await providerService.testConnection(input))
    }),
    routeEntry(modelsGetProviderCatalogRoute, async (rawInput) => {
      const input = modelsGetProviderCatalogRoute.input.parse(rawInput)
      const providerModels = providerSettings.getProviderModels(input.providerId) ?? []
      const customModels = providerSettings.getCustomModels(input.providerId) ?? []
      const dbProviderModels = providerSettings.getDbProviderModels(input.providerId) ?? []
      const modelIds = Array.from(
        new Set([
          ...providerModels.map((model) => model.id),
          ...customModels.map((model) => model.id),
          ...dbProviderModels.map((model) => model.id)
        ])
      )
      return modelsGetProviderCatalogRoute.output.parse({
        catalog: {
          providerModels,
          customModels,
          dbProviderModels,
          modelStatusMap: providerSettings.getBatchModelStatus(input.providerId, modelIds)
        }
      })
    }),
    [
      modelsListRuntimeRoute.name,
      async (rawInput) => {
        const input = modelsListRuntimeRoute.input.parse(rawInput)
        return projectJsonRouteOutput(modelsListRuntimeRoute.output, {
          models: await providerRuntime.getModelList(input.providerId)
        })
      }
    ],
    [
      modelsSetBatchStatusRoute.name,
      async (rawInput) => {
        const input = modelsSetBatchStatusRoute.input.parse(rawInput)
        await providerRuntime.batchUpdateModelStatus(input.providerId, input.updates)
        const result = modelsSetBatchStatusRoute.output.parse({ results: input.updates })
        recordActivity({
          category: 'model',
          action: 'updated',
          targetType: 'model',
          targetId: input.providerId,
          targetLabel: input.providerId,
          routeName: 'settings-provider',
          routeParams: { providerId: input.providerId },
          summaryKey: 'settings.controlCenter.activity.modelBatchUpdated',
          summaryParams: { count: input.updates.length }
        })
        return result
      }
    ],
    [
      modelsSetStatusRoute.name,
      async (rawInput, context) => {
        const input = modelsSetStatusRoute.input.parse(rawInput)
        if (
          context.caller.kind === 'cli' &&
          !providerSettings.isKnownModel(input.providerId, input.modelId)
        ) {
          throw new CliRequestError('not_found', 'Model was not found', { httpStatus: 404 })
        }
        await providerRuntime.updateModelStatus(input.providerId, input.modelId, input.enabled)
        const result = modelsSetStatusRoute.output.parse(input)
        recordActivity({
          category: 'model',
          action: input.enabled ? 'enabled' : 'disabled',
          targetType: 'model',
          targetId: input.modelId,
          targetLabel: input.modelId,
          routeName: 'settings-provider',
          routeParams: { providerId: input.providerId },
          summaryKey: 'settings.controlCenter.activity.modelStatusChanged',
          summaryParams: { model: input.modelId }
        })
        return result
      }
    ],
    routeEntry(modelsAddCustomRoute, async (rawInput) => {
      const input = modelsAddCustomRoute.input.parse(rawInput)
      return modelsAddCustomRoute.output.parse({
        model: await providerRuntime.addCustomModel(input.providerId, input.model)
      })
    }),
    [
      modelsSaveCustomRoute.name,
      async (rawInput, context) => {
        requireRendererCaller(context)
        const input = modelsSaveCustomRoute.input.parse(rawInput)
        const savedModel = providerSettings.saveCustomModel({
          ...input,
          model: input.model as MODEL_META
        })
        providerRuntime.notifyProviderCatalogExternalWrite(input.providerId)
        return modelsSaveCustomRoute.output.parse({ model: savedModel })
      }
    ],
    routeEntry(modelsRemoveCustomRoute, async (rawInput) => {
      const input = modelsRemoveCustomRoute.input.parse(rawInput)
      return modelsRemoveCustomRoute.output.parse({
        removed: await providerRuntime.removeCustomModel(input.providerId, input.modelId)
      })
    }),
    routeEntry(modelsUpdateCustomRoute, async (rawInput) => {
      const input = modelsUpdateCustomRoute.input.parse(rawInput)
      return modelsUpdateCustomRoute.output.parse({
        updated: await providerRuntime.updateCustomModel(
          input.providerId,
          input.modelId,
          input.updates
        )
      })
    }),
    routeEntry(modelsGetConfigRoute, async (rawInput) => {
      const input = modelsGetConfigRoute.input.parse(rawInput)
      return modelsGetConfigRoute.output.parse({
        config: providerSettings.getModelConfig(
          input.modelId,
          input.providerId,
          undefined,
          undefined,
          input.routeOverride
        )
      })
    }),
    routeEntry(modelsSetConfigRoute, async (rawInput) => {
      const input = modelsSetConfigRoute.input.parse(rawInput)
      providerSettings.setModelConfig(input.modelId, input.providerId, input.config)
      providerRuntime.notifyProviderCatalogExternalWrite(input.providerId, 'config')
      return modelsSetConfigRoute.output.parse({
        config: providerSettings.getModelConfig(input.modelId, input.providerId)
      })
    }),
    routeEntry(modelsResetConfigRoute, async (rawInput) => {
      const input = modelsResetConfigRoute.input.parse(rawInput)
      providerSettings.resetModelConfig(input.modelId, input.providerId)
      providerRuntime.notifyProviderCatalogExternalWrite(input.providerId, 'config')
      return modelsResetConfigRoute.output.parse({ reset: true })
    }),
    routeEntry(modelsGetProviderConfigsRoute, async (rawInput) => {
      const input = modelsGetProviderConfigsRoute.input.parse(rawInput)
      return modelsGetProviderConfigsRoute.output.parse({
        configs: providerSettings.getProviderModelConfigs(input.providerId)
      })
    }),
    routeEntry(modelsHasUserConfigRoute, async (rawInput) => {
      const input = modelsHasUserConfigRoute.input.parse(rawInput)
      return modelsHasUserConfigRoute.output.parse({
        hasConfig: providerSettings.hasUserModelConfig(input.modelId, input.providerId)
      })
    }),
    routeEntry(modelsExportConfigsRoute, async (rawInput) => {
      modelsExportConfigsRoute.input.parse(rawInput)
      return modelsExportConfigsRoute.output.parse({
        configs: providerSettings.exportModelConfigs()
      })
    }),
    routeEntry(modelsImportConfigsRoute, async (rawInput) => {
      const input = modelsImportConfigsRoute.input.parse(rawInput)
      providerSettings.importModelConfigs(input.configs, input.overwrite)
      return modelsImportConfigsRoute.output.parse({
        imported: true,
        overwrite: input.overwrite
      })
    }),
    routeEntry(modelsGetCapabilitiesRoute, async (rawInput) => {
      const input = modelsGetCapabilitiesRoute.input.parse(rawInput)
      const snapshot = providerSettings.getCapabilitySnapshot(input)
      return modelsGetCapabilitiesRoute.output.parse({
        capabilities: {
          ...snapshot,
          temperatureCapability: snapshot.temperatureCapability ?? null
        }
      })
    }),
    routeEntry(modelsTranscribeAudioRoute, async (rawInput) => {
      const input = modelsTranscribeAudioRoute.input.parse(rawInput)
      return modelsTranscribeAudioRoute.output.parse({
        text: await providerRuntime.transcribeAudioStandalone(
          input.providerId,
          input.modelId,
          input.audioBase64,
          input.mimeType,
          input.filename
        )
      })
    }),
    routeEntry(oauthGithubCopilotStartLoginRoute, async (rawInput) => {
      const input = oauthGithubCopilotStartLoginRoute.input.parse(rawInput)
      return oauthGithubCopilotStartLoginRoute.output.parse({
        success: await oauthService.startGitHubCopilotLogin(input.providerId)
      })
    }),
    routeEntry(oauthGithubCopilotStartDeviceFlowLoginRoute, async (rawInput) => {
      const input = oauthGithubCopilotStartDeviceFlowLoginRoute.input.parse(rawInput)
      return oauthGithubCopilotStartDeviceFlowLoginRoute.output.parse({
        success: await oauthService.startGitHubCopilotDeviceFlowLogin(input.providerId)
      })
    }),
    routeEntry(oauthChatGPTGetStatusRoute, async (rawInput) => {
      oauthChatGPTGetStatusRoute.input.parse(rawInput)
      return oauthChatGPTGetStatusRoute.output.parse({
        status: await oauthService.getChatGPTStatus()
      })
    }),
    routeEntry(oauthChatGPTStartLoginRoute, async (rawInput) => {
      const input = oauthChatGPTStartLoginRoute.input.parse(rawInput)
      return oauthChatGPTStartLoginRoute.output.parse({
        status: await oauthService.startChatGPTLogin(input)
      })
    }),
    routeEntry(oauthChatGPTReopenBrowserRoute, async (rawInput) => {
      oauthChatGPTReopenBrowserRoute.input.parse(rawInput)
      return oauthChatGPTReopenBrowserRoute.output.parse({
        status: await oauthService.reopenChatGPTBrowser()
      })
    }),
    routeEntry(oauthChatGPTCancelLoginRoute, async (rawInput) => {
      oauthChatGPTCancelLoginRoute.input.parse(rawInput)
      return oauthChatGPTCancelLoginRoute.output.parse({
        status: await oauthService.cancelChatGPTLogin()
      })
    }),
    routeEntry(oauthChatGPTLogoutRoute, async (rawInput) => {
      oauthChatGPTLogoutRoute.input.parse(rawInput)
      return oauthChatGPTLogoutRoute.output.parse(await oauthService.logoutChatGPT())
    }),
    routeEntry(oauthChatGPTDismissNoticeRoute, async (rawInput) => {
      const input = oauthChatGPTDismissNoticeRoute.input.parse(rawInput)
      return oauthChatGPTDismissNoticeRoute.output.parse({
        status: await oauthService.dismissChatGPTNotice(input.notice)
      })
    }),
    routeEntry(oauthTokenDanceConnectRoute, async (rawInput, context) => {
      oauthTokenDanceConnectRoute.input.parse(rawInput)
      return oauthTokenDanceConnectRoute.output.parse({
        success: await oauthService.connectTokenDance(requireRendererCaller(context).webContentsId)
      })
    }),
    routeEntry(oauthTokenDanceCancelConnectRoute, async (rawInput, context) => {
      oauthTokenDanceCancelConnectRoute.input.parse(rawInput)
      oauthService.cancelTokenDanceConnect(requireRendererCaller(context).webContentsId)
      return oauthTokenDanceCancelConnectRoute.output.parse({})
    }),
    routeEntry(oauthTraceEngineBeginConnectRoute, async (rawInput, context) => {
      oauthTraceEngineBeginConnectRoute.input.parse(rawInput)
      return oauthTraceEngineBeginConnectRoute.output.parse({
        userCode: await oauthService.beginTraceEngineConnect(
          requireRendererCaller(context).webContentsId
        )
      })
    }),
    routeEntry(oauthTraceEngineFinishConnectRoute, async (rawInput) => {
      const input = oauthTraceEngineFinishConnectRoute.input.parse(rawInput)
      return oauthTraceEngineFinishConnectRoute.output.parse({
        success: await oauthService.finishTraceEngineConnect(input.providerId)
      })
    }),
    routeEntry(oauthTraceEngineCancelConnectRoute, async (rawInput) => {
      oauthTraceEngineCancelConnectRoute.input.parse(rawInput)
      oauthService.cancelTraceEngineConnect()
      return oauthTraceEngineCancelConnectRoute.output.parse({})
    }),
    routeEntry(oauthXaiGrokGetStatusRoute, async (rawInput) => {
      oauthXaiGrokGetStatusRoute.input.parse(rawInput)
      return oauthXaiGrokGetStatusRoute.output.parse({
        status: await oauthService.getXaiGrokStatus()
      })
    }),
    routeEntry(oauthXaiGrokStartDeviceLoginRoute, async (rawInput) => {
      oauthXaiGrokStartDeviceLoginRoute.input.parse(rawInput)
      return oauthXaiGrokStartDeviceLoginRoute.output.parse({
        status: await oauthService.startXaiGrokDeviceLogin()
      })
    }),
    routeEntry(oauthXaiGrokCancelLoginRoute, async (rawInput) => {
      oauthXaiGrokCancelLoginRoute.input.parse(rawInput)
      return oauthXaiGrokCancelLoginRoute.output.parse({
        status: await oauthService.cancelXaiGrokLogin()
      })
    }),
    routeEntry(oauthXaiGrokLogoutRoute, async (rawInput) => {
      oauthXaiGrokLogoutRoute.input.parse(rawInput)
      return oauthXaiGrokLogoutRoute.output.parse({
        status: await oauthService.logoutXaiGrok()
      })
    })
  ])
}
