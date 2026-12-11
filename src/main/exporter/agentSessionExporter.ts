import path from 'node:path'
import type { NowledgeMemConnections } from '@/nowledgeMem'
import type { SettingsStore } from '@/config/settingsStore'
import type { NowledgeExportInput } from '@shared/types/nowledgeMemPlugin'
import type { NowledgeMemThread } from '@shared/types/nowledgeMem'
import { submitNowledgeThread } from './nowledgeMemClient'
import type { ProviderSettingsPort } from '@/provider/settings'
import type { AgentManager } from '@/agent/manager/agentManager'
import type { SessionTranscriptReadPort } from '@/session/data/contracts'
import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import { isCompactionMessageMetadata } from '@/agent/dim/messageProjection'
import type { AppSessionService } from '@/agent/shared/appSessionService'
import type { Message } from '@shared/chat'
import type {
  AssistantMessageBlock,
  ChatMessageRecord,
  SessionGenerationSettings,
  SessionRecord,
  UserMessageContent
} from '@shared/types/agent-interface'
import type { CONVERSATION } from '@shared/types/session'
import {
  buildConversationExportContent,
  generateExportFilename,
  type ConversationExportFormat
} from './formats/conversationExporter'
import {
  OBSIDIAN_VAULT_PATH_SETTING_KEY,
  isExistingDirectory,
  sanitizeObsidianNoteName,
  writeUniqueMarkdownNote
} from './obsidianVault'
import {
  isPdfAttachment,
  normalizeAttachmentRepresentationPreference,
  normalizeAttachmentResolvedRepresentation,
  normalizePdfEmbeddedTextCoverage
} from '@shared/utils/attachmentRepresentation'

export type ObsidianExportResult =
  | { status: 'canceled' }
  | { status: 'exported'; filename: string; filePath: string; vaultPath: string }

export class AgentSessionExportService {
  constructor(
    private readonly dependencies: {
      nowledgeMemConnections?: NowledgeMemConnections
      agentManager: Pick<AgentManager, 'resolveBackend' | 'resolveSessionHandle'>
      appSessionService: Pick<AppSessionService, 'get'>
      transcript: Pick<SessionTranscriptReadPort, 'getMessages'>
      providerSettings: Pick<ProviderSettingsPort, 'getModelConfig'>
      settings?: Pick<SettingsStore, 'get' | 'set'>
      selectDirectory?: () => Promise<{ canceled: boolean; filePaths: string[] }>
    }
  ) {}

  async submitToNowledgeMem(input: NowledgeExportInput): Promise<{ threadId: string }> {
    const connection = this.dependencies.nowledgeMemConnections?.getExportConfig()
    if (!connection || connection.baseUrl !== input.apiBaseUrl) {
      throw new Error('The Nowledge export destination changed; confirm it again')
    }
    const exported = await this.export(input.sessionId, 'nowledge-mem')
    const thread = JSON.parse(exported.content) as NowledgeMemThread
    if (!thread.messages.length) throw new Error('There are no sent messages to export')
    const result = await submitNowledgeThread(thread, connection)
    if (!result.success) throw new Error(result.error || 'Nowledge export failed')
    return { threadId: thread.thread_id }
  }

  async export(
    sessionId: string,
    format: ConversationExportFormat
  ): Promise<{ filename: string; content: string }> {
    const session = this.dependencies.appSessionService.get(sessionId)
    if (!session) throw new Error(`Session not found: ${sessionId}`)

    const handle = this.dependencies.agentManager.resolveSessionHandle(
      toAppSessionId(sessionId)
    ).handle
    const state = await handle.snapshot()
    const generationSettings = await handle.settings.getGenerationSettings()
    const providerId = state?.providerId?.trim() ?? ''
    const modelId = state?.modelId?.trim() ?? ''
    const conversation = this.buildConversation(session, providerId, modelId, generationSettings)
    const records = await this.dependencies.transcript.getMessages(sessionId)
    const messages = records
      .filter((record) => record.status === 'sent' && !isCompactionMessageMetadata(record.metadata))
      .sort((left, right) => left.orderSeq - right.orderSeq)
      .map((record) => this.mapMessage(record, providerId, modelId))
    return {
      filename: generateExportFilename(format, conversation),
      content: buildConversationExportContent(conversation, messages, format)
    }
  }

  async exportToObsidian(
    sessionId: string,
    options?: { chooseVault?: boolean }
  ): Promise<ObsidianExportResult> {
    const session = this.dependencies.appSessionService.get(sessionId)
    if (!session) throw new Error(`Session not found: ${sessionId}`)

    const exported = await this.export(sessionId, 'markdown')
    const vaultPath = await this.resolveObsidianVaultPath(Boolean(options?.chooseVault))
    if (!vaultPath) {
      return { status: 'canceled' }
    }

    const baseName = sanitizeObsidianNoteName(session.title, exported.filename)
    const { filename, filePath } = await writeUniqueMarkdownNote(
      vaultPath,
      baseName,
      exported.content
    )
    try {
      this.dependencies.settings?.set(OBSIDIAN_VAULT_PATH_SETTING_KEY, vaultPath)
    } catch (error) {
      console.warn('[AgentSessionExporter] Failed to persist Obsidian vault path setting:', error)
    }
    return {
      status: 'exported',
      filename,
      filePath,
      vaultPath
    }
  }

  private async resolveObsidianVaultPath(chooseVault: boolean): Promise<string | null> {
    if (!chooseVault) {
      const rawSaved = this.dependencies.settings?.get<unknown>(OBSIDIAN_VAULT_PATH_SETTING_KEY)
      if (typeof rawSaved === 'string' && rawSaved.trim().length > 0) {
        const resolvedSaved = path.resolve(rawSaved)
        if (await isExistingDirectory(resolvedSaved)) {
          return resolvedSaved
        }
      }
    }

    if (!this.dependencies.selectDirectory) {
      throw new Error('Obsidian vault selection is unavailable')
    }

    const selection = await this.dependencies.selectDirectory()
    const selected = selection.filePaths[0]
    if (selection.canceled || !selected || selected.trim().length === 0) {
      return null
    }

    const resolvedSelected = path.resolve(selected)
    if (!(await isExistingDirectory(resolvedSelected))) {
      throw new Error('Selected Obsidian vault folder does not exist or is not a directory')
    }
    return resolvedSelected
  }

  private buildConversation(
    session: SessionRecord,
    providerId: string,
    modelId: string,
    generationSettings: SessionGenerationSettings | null
  ): CONVERSATION {
    const isAcpAgent = this.dependencies.agentManager.resolveBackend(session.agentId).kind === 'acp'
    const resolvedProviderId = providerId || (isAcpAgent ? 'acp' : '')
    const resolvedModelId = modelId || (isAcpAgent ? session.agentId : '')
    const modelConfig =
      resolvedProviderId && resolvedModelId
        ? this.dependencies.providerSettings.getModelConfig(resolvedModelId, resolvedProviderId)
        : undefined
    return {
      id: session.id,
      title: session.title,
      settings: {
        systemPrompt: generationSettings?.systemPrompt ?? '',
        temperature: generationSettings?.temperature ?? modelConfig?.temperature ?? 0.7,
        contextLength: generationSettings?.contextLength ?? modelConfig?.contextLength ?? 32000,
        maxTokens: generationSettings?.maxTokens ?? modelConfig?.maxTokens ?? 8000,
        providerId: resolvedProviderId,
        modelId: resolvedModelId,
        artifacts: 0,
        thinkingBudget: generationSettings?.thinkingBudget,
        reasoningEffort: generationSettings?.reasoningEffort,
        verbosity: generationSettings?.verbosity
      },
      createdAt: session.createdAt,
      updatedAt: session.updatedAt,
      is_pinned: session.isPinned ? 1 : 0
    }
  }

  private mapMessage(
    record: ChatMessageRecord,
    fallbackProviderId: string,
    fallbackModelId: string
  ): Message {
    const metadata = this.parseMetadata(record.metadata)
    const base: Omit<Message, 'content' | 'role'> = {
      id: record.id,
      timestamp: record.createdAt,
      avatar: '',
      name: record.role === 'user' ? 'You' : 'Assistant',
      model_name: metadata.model ?? fallbackModelId,
      model_id: metadata.model ?? fallbackModelId,
      model_provider: metadata.provider ?? fallbackProviderId,
      status: record.status,
      error: '',
      usage: {
        context_usage: 0,
        tokens_per_second: metadata.tokensPerSecond ?? 0,
        total_tokens: metadata.totalTokens ?? 0,
        generation_time: metadata.generationTime ?? 0,
        first_token_time: metadata.firstTokenTime ?? 0,
        reasoning_start_time: 0,
        reasoning_end_time: 0,
        input_tokens: metadata.inputTokens ?? 0,
        output_tokens: metadata.outputTokens ?? 0
      },
      conversationId: record.sessionId,
      is_variant: 0
    }
    if (record.role === 'user') {
      return { ...base, role: 'user', content: this.parseUserContent(record.content) }
    }

    const assistantMessage = {
      ...base,
      role: 'assistant' as const,
      content: this.parseAssistantBlocks(record.content, record.createdAt),
      metadata
    }
    return assistantMessage
  }

  private parseUserContent(content: string): Message['content'] {
    const fallback = { text: '', files: [], links: [], search: false, think: false }
    try {
      const parsed = JSON.parse(content) as UserMessageContent | Record<string, unknown> | string
      if (typeof parsed === 'string') return { ...fallback, text: parsed }
      if (!parsed || typeof parsed !== 'object') return fallback
      const record = parsed as Record<string, unknown>
      const files = Array.isArray(record.files)
        ? (record.files as Array<Record<string, unknown>>).map((file) => {
            const name = typeof file.name === 'string' ? file.name : ''
            const path = typeof file.path === 'string' ? file.path : ''
            const type = typeof file.type === 'string' ? file.type : undefined
            const mimeType =
              typeof file.mimeType === 'string'
                ? file.mimeType
                : (type ?? 'application/octet-stream')
            const resolvedRepresentation = normalizeAttachmentResolvedRepresentation(
              file.resolvedRepresentation
            )
            const pdfAttachment = isPdfAttachment({ name, path, type, mimeType })
            return {
              name,
              content:
                resolvedRepresentation?.kind === 'embedded_text' &&
                pdfAttachment &&
                typeof file.content === 'string'
                  ? file.content
                  : '',
              mimeType,
              metadata: {
                fileName: name,
                fileSize: typeof file.size === 'number' ? file.size : 0,
                fileCreated: new Date(),
                fileModified: new Date()
              },
              token: 0,
              path,
              requestedRepresentation: normalizeAttachmentRepresentationPreference(
                file.requestedRepresentation
              ),
              pdfTextCoverage: pdfAttachment
                ? normalizePdfEmbeddedTextCoverage(file.pdfTextCoverage)
                : undefined,
              resolvedRepresentation
            }
          })
        : []
      const links = Array.isArray(record.links)
        ? (record.links as unknown[]).filter((link): link is string => typeof link === 'string')
        : []
      return {
        ...fallback,
        text: typeof record.text === 'string' ? record.text : '',
        files,
        links,
        ...(Array.isArray(record.inlineItems)
          ? { inlineItems: record.inlineItems as UserMessageContent['inlineItems'] }
          : {}),
        search: Boolean(record.search),
        think: Boolean(record.think)
      }
    } catch {
      return { ...fallback, text: content.trim() }
    }
  }

  private parseAssistantBlocks(content: string, timestamp: number): Message['content'] {
    try {
      const parsed = JSON.parse(content) as AssistantMessageBlock[] | string
      if (typeof parsed === 'string') {
        return [{ type: 'content', content: parsed, status: 'success', timestamp }]
      }
      return Array.isArray(parsed) ? (parsed as unknown as Message['content']) : []
    } catch {
      return content.trim()
        ? [{ type: 'content', content: content.trim(), status: 'success', timestamp }]
        : []
    }
  }

  private parseMetadata(raw: string): {
    totalTokens?: number
    inputTokens?: number
    outputTokens?: number
    generationTime?: number
    firstTokenTime?: number
    tokensPerSecond?: number
    model?: string
    provider?: string
  } {
    try {
      const parsed = JSON.parse(raw) as Record<string, unknown>
      if (!parsed || typeof parsed !== 'object') return {}
      return {
        totalTokens: typeof parsed.totalTokens === 'number' ? parsed.totalTokens : undefined,
        inputTokens: typeof parsed.inputTokens === 'number' ? parsed.inputTokens : undefined,
        outputTokens: typeof parsed.outputTokens === 'number' ? parsed.outputTokens : undefined,
        generationTime:
          typeof parsed.generationTime === 'number' ? parsed.generationTime : undefined,
        firstTokenTime:
          typeof parsed.firstTokenTime === 'number' ? parsed.firstTokenTime : undefined,
        tokensPerSecond:
          typeof parsed.tokensPerSecond === 'number' ? parsed.tokensPerSecond : undefined,
        model: typeof parsed.model === 'string' ? parsed.model : undefined,
        provider: typeof parsed.provider === 'string' ? parsed.provider : undefined
      }
    } catch {
      return {}
    }
  }
}
