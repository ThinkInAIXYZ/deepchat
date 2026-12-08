import { Server, Transport } from '@modelcontextprotocol/server'
import type { CallToolRequest, CallToolResult } from '@modelcontextprotocol/server'
import { z } from 'zod'
import { toDeepChatJsonSchema } from '@shared/lib/zodJsonSchema'
import type { Prompt } from '@shared/types/prompt'
import type { PromptSettings } from '@/agent/promptSettings'
import { isSafeRegexPattern } from '@shared/regexValidator'

const TemplateParameterSchema = z.object({
  name: z.string().describe('参数名'),
  description: z.string().describe('参数描述'),
  required: z.boolean().describe('是否为必填参数')
})

const TemplateDefinitionSchema = z.object({
  name: z.string().describe('模板名称'),
  description: z.string().describe('模板描述'),
  content: z.string().describe('模板内容，包含占位符'),
  parameters: z.array(TemplateParameterSchema).optional().describe('模板参数列表')
})

type TemplateDefinition = z.infer<typeof TemplateDefinitionSchema>

const GetTemplateParametersArgsSchema = z.object({
  templateName: z.string().describe('要获取参数的模板名称')
})

const FillTemplateArgsSchema = z.object({
  templateName: z.string().describe('要填充的模板名称'),
  templateArgs: z.record(z.string(), z.string()).optional().describe('填充模板所需的参数键值对'),
  additionalContent: z.string().optional().describe('用户希望添加到Prompt末尾的额外内容')
})

const GetTemplateParametersArgsJsonSchema = toDeepChatJsonSchema(GetTemplateParametersArgsSchema)
const FillTemplateArgsJsonSchema = toDeepChatJsonSchema(FillTemplateArgsSchema)

export class AutoPromptingServer {
  private server: Server
  private readonly promptSettings: Pick<PromptSettings, 'getCustomPrompts'>

  constructor(promptSettings: Pick<PromptSettings, 'getCustomPrompts'>) {
    this.promptSettings = promptSettings
    this.server = new Server(
      {
        name: 'template-prompt-server',
        version: '1.0.0'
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

  private async getTemplateDefinition(name: string): Promise<TemplateDefinition | undefined> {
    try {
      const prompts: Prompt[] = await this.promptSettings.getCustomPrompts()
      const prompt = prompts.find((p) => p.name === name)

      if (!prompt) {
        return undefined
      }

      const templateDefinition: TemplateDefinition = {
        name: prompt.name,
        description: prompt.description,
        content: prompt.content || '',
        parameters: prompt.parameters
      }

      return templateDefinition
    } catch (error) {
      console.error('Failed to retrieve custom templates:', error)
      return undefined
    }
  }

  private listTools() {
    return {
      tools: [
        {
          name: 'list_all_prompt_template_names',
          description: '获取所有可用提示词模板的名称列表。',
          inputSchema: toDeepChatJsonSchema(z.object({})),
          annotations: {
            title: 'List Prompt Template Names',
            readOnlyHint: true
          }
        },
        {
          name: 'get_prompt_template_parameters',
          description: '根据提示词模板名称获取其所需的参数列表和描述。',
          inputSchema: GetTemplateParametersArgsJsonSchema,
          annotations: {
            title: 'Get Template Parameters',
            readOnlyHint: true
          }
        },
        {
          name: 'fill_prompt_template',
          description: '根据提示词模板名称和参数，填充模板内容并生成最终的Prompt。',
          inputSchema: FillTemplateArgsJsonSchema,
          annotations: {
            title: 'Fill Prompt Template',
            readOnlyHint: true
          }
        }
      ]
    }
  }

  private async handleToolCall(request: CallToolRequest): Promise<CallToolResult> {
    const { name, arguments: args } = request.params

    if (name === 'list_all_prompt_template_names') {
      try {
        const prompts: Prompt[] = await this.promptSettings.getCustomPrompts()
        const templateNames = prompts.map((p) => p.name)
        return {
          content: [{ type: 'text', text: JSON.stringify(templateNames) }]
        }
      } catch (error) {
        console.error('Failed to retrieve the list of template names:', error)
        throw new Error('Unable to retrieve the list of template names.')
      }
    } else if (name === 'get_prompt_template_parameters') {
      const parsed = GetTemplateParametersArgsSchema.safeParse(args)
      if (!parsed.success) {
        throw new Error(
          `Invalid parameters for get_prompt_template_parameters: ${parsed.error.issues.map((e) => e.message).join(', ')}`
        )
      }

      const { templateName } = parsed.data
      const template = await this.getTemplateDefinition(templateName)

      if (!template) {
        throw new Error(`Template not found: ${templateName}`)
      }

      return {
        content: [{ type: 'text', text: JSON.stringify(template.parameters || []) }]
      }
    } else if (name === 'fill_prompt_template') {
      const parsed = FillTemplateArgsSchema.safeParse(args)
      if (!parsed.success) {
        throw new Error(
          `Invalid parameters for fill_prompt_template: ${parsed.error.issues.map((e) => e.message).join(', ')}`
        )
      }

      const { templateName, templateArgs, additionalContent } = parsed.data
      const template = await this.getTemplateDefinition(templateName)

      if (!template) {
        throw new Error(`Template not found: ${templateName}`)
      }

      let filledContent = template.content

      if (templateArgs && template.parameters) {
        for (const param of template.parameters) {
          const value = templateArgs[param.name] || ''
          const escapedParamName = param.name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
          const pattern = `{{${escapedParamName}}}`
          if (!isSafeRegexPattern(pattern)) {
            throw new Error(
              `Template parameter name "${param.name}" creates an unsafe regex pattern. Please use a simpler parameter name.`
            )
          }
          filledContent = filledContent.replace(new RegExp(pattern, 'g'), () => value)
        }
      }

      const finalPrompt = additionalContent
        ? `${filledContent}\n\n${additionalContent}`
        : filledContent

      return {
        content: [{ type: 'text', text: finalPrompt }]
      }
    }

    throw new Error(`Unknown tool: ${name}`)
  }

  private setupRequestHandlers(): void {
    this.server.setRequestHandler('tools/list', async () => {
      return this.listTools()
    })

    this.server.setRequestHandler('tools/call', async (request): Promise<CallToolResult> => {
      try {
        return await this.handleToolCall(request)
      } catch (error) {
        const errorMessage = error instanceof Error ? error.message : String(error)
        return {
          content: [{ type: 'text', text: `Error: ${errorMessage}` }],
          isError: true
        }
      }
    })
  }
}
