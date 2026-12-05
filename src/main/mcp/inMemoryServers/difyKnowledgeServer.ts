import logger from '@shared/logger'
import { Server, Transport } from '@modelcontextprotocol/server'
import { z } from 'zod'
import { toDeepChatJsonSchema } from '@shared/lib/zodJsonSchema'
import axios from 'axios'

const DifyKnowledgeSearchArgsSchema = z.object({
  query: z.string().describe('搜索查询内容 (必填)'),
  topK: z.number().optional().default(5).describe('返回结果数量 (默认5条)'),
  scoreThreshold: z.number().optional().default(0.2).describe('相似度阈值 (0-1之间，默认0.2)')
})

interface DifySearchResponse {
  query: {
    content: string
  }
  records: Array<{
    segment: {
      id: string
      position: number
      document_id: string
      content: string
      word_count: number
      tokens: number
      keywords: string[]
      index_node_id: string
      index_node_hash: string
      hit_count: number
      enabled: boolean
      status: string
      created_by: string
      created_at: number
      indexing_at: number
      completed_at: number
      document?: {
        id: string
        data_source_type: string
        name: string
      }
    }
    score: number
  }>
}

import type { MCPTextContent } from '@shared/types/mcp'

export class DifyKnowledgeServer {
  private server: Server
  private configs: Array<{
    apiKey: string
    endpoint: string
    datasetId: string
    description: string
    enabled: boolean
  }> = []

  constructor(env?: Record<string, unknown>) {
    if (!env) {
      throw new Error('需要提供Dify知识库配置')
    }

    const envs = env.configs

    if (!Array.isArray(envs) || envs.length === 0) {
      throw new Error('需要提供至少一个Dify知识库配置')
    }

    for (const env of envs) {
      const config = env && typeof env === 'object' ? (env as Record<string, unknown>) : {}
      const apiKey = String(config.apiKey ?? '')
      const datasetId = String(config.datasetId ?? '')
      const description = String(config.description ?? '')
      const endpoint = String(config.endpoint ?? '') || 'https://api.dify.ai/v1'

      if (!apiKey) {
        throw new Error('需要提供Dify API Key')
      }
      if (!datasetId) {
        throw new Error('需要提供Dify Dataset ID')
      }
      if (!description) {
        throw new Error('需要提供对这个知识库的描述，以方便ai决定是否检索此知识库')
      }

      this.configs.push({
        apiKey,
        datasetId,
        endpoint,
        description,
        enabled: config.enabled === true || String(config.enabled ?? '').toLowerCase() === 'true'
      })
    }

    this.server = new Server(
      {
        name: 'deepchat-inmemory/dify-knowledge-server',
        version: '0.1.0'
      },
      {
        capabilities: {
          tools: {}
        }
      }
    )

    this.setupRequestHandlers()
  }

  public startServer(transport: Transport): void {
    this.server.connect(transport)
  }

  private setupRequestHandlers(): void {
    this.server.setRequestHandler('tools/list', async () => {
      const tools = this.configs
        .filter((conf) => conf.enabled)
        .map((config, index) => {
          const suffix = this.configs.length > 1 ? `_${index + 1}` : ''
          return {
            name: `dify_knowledge_search${suffix}`,
            description: config.description,
            inputSchema: toDeepChatJsonSchema(DifyKnowledgeSearchArgsSchema),
            annotations: {
              title: 'Dify Knowledge Search',
              readOnlyHint: true,
              openWorldHint: true
            }
          }
        })

      return { tools }
    })

    this.server.setRequestHandler('tools/call', async (request) => {
      const { name, arguments: parameters } = request.params

      if (name.startsWith('dify_knowledge_search')) {
        try {
          const enabledConfigs = this.configs.filter((config) => config.enabled)
          let configIndex = 0
          const match = name.match(/_([0-9]+)$/)
          if (match) {
            configIndex = parseInt(match[1], 10) - 1
          }

          if (configIndex < 0 || configIndex >= enabledConfigs.length) {
            throw new Error(`无效的知识库索引: ${configIndex}`)
          }

          const actualConfigIndex = this.configs.findIndex(
            (config) => config === enabledConfigs[configIndex]
          )

          return await this.performDifyKnowledgeSearch(parameters, actualConfigIndex)
        } catch (error) {
          console.error('Dify知识库搜索失败:', error)
          return {
            content: [
              {
                type: 'text',
                text: `搜索失败: ${error instanceof Error ? error.message : String(error)}`
              }
            ]
          }
        }
      }

      return {
        content: [
          {
            type: 'text',
            text: `未知工具: ${name}`
          }
        ]
      }
    })
  }

  private async performDifyKnowledgeSearch(
    parameters: Record<string, unknown> | undefined,
    configIndex: number = 0
  ): Promise<{ content: MCPTextContent[] }> {
    const {
      query,
      topK = 5,
      scoreThreshold = 0.2
    } = parameters as {
      query: string
      topK?: number
      scoreThreshold?: number
    }

    if (!query) {
      throw new Error('查询内容不能为空')
    }

    const config = this.configs[configIndex]

    try {
      const url = `${config.endpoint.replace(/\/$/, '')}/datasets/${config.datasetId}/retrieve`

      const retrievalModel = {
        search_method: 'semantic_search',
        reranking_enable: false,
        top_k: topK,
        score_threshold_enabled: false,
        score_threshold: null
      }

      logger.info('performDifyKnowledgeSearch request', url, {
        query,
        score_threshold: scoreThreshold,
        retrieval_model: retrievalModel
      })

      const response = await axios.post<DifySearchResponse>(
        url,
        {
          query,
          retrieval_model: retrievalModel
        },
        {
          headers: {
            'Content-Type': 'application/json',
            Authorization: `Bearer ${config.apiKey}`
          }
        }
      )

      const results = response.data.records.map((record) => {
        const docName = record.segment.document?.name || '未知文档'
        const docId = record.segment.document_id
        const content = record.segment.content
        const score = record.score

        return {
          title: docName,
          documentId: docId,
          content: content,
          score: score,
          keywords: record.segment.keywords || []
        }
      })

      let resultText = `### 查询: ${query}\n\n`

      if (results.length === 0) {
        resultText += '未找到相关结果。'
      } else {
        resultText += `找到 ${results.length} 条相关结果:\n\n`

        results.forEach((result, index) => {
          resultText += `#### ${index + 1}. ${result.title} (相关度: ${(result.score * 100).toFixed(2)}%)\n`
          resultText += `${result.content}\n\n`

          if (result.keywords && result.keywords.length > 0) {
            resultText += `关键词: ${result.keywords.join(', ')}\n\n`
          }
        })
      }

      return {
        content: [
          {
            type: 'text',
            text: resultText
          }
        ]
      }
    } catch (error) {
      console.error('Dify API请求失败:', error)
      if (axios.isAxiosError(error) && error.response) {
        throw new Error(
          `Dify API错误 (${error.response.status}): ${JSON.stringify(error.response.data)}`
        )
      }
      throw error
    }
  }
}
