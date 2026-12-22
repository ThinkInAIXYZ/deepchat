import { Image, token, type ImageStyle, type StyleProp } from 'nsh'
import logoDark from '../../assets/logo-dark.png'
import aihubmixIcon from '../../assets/llm-icons/aihubmix.png'
import anthropicIcon from '../../assets/llm-icons/claude-color.svg'
import deepseekIcon from '../../assets/llm-icons/deepseek-color.svg'
import geminiIcon from '../../assets/llm-icons/gemini-color.svg'
import grokIcon from '../../assets/llm-icons/grok.svg'
import kimiIcon from '../../assets/llm-icons/kimi-color.svg'
import minimaxIcon from '../../assets/llm-icons/minimax-color.svg'
import newapiIcon from '../../assets/llm-icons/newapi.svg'
import ollamaIcon from '../../assets/llm-icons/ollama.svg'
import openaiIcon from '../../assets/llm-icons/openai.svg'
import openrouterIcon from '../../assets/llm-icons/openrouter.svg'
import ppioIcon from '../../assets/llm-icons/ppio-color.svg'
import qwenIcon from '../../assets/llm-icons/qwen-color.svg'
import siliconIcon from '../../assets/llm-icons/siliconcloud-color.svg'
import stepfunIcon from '../../assets/llm-icons/stepfun-color.svg'
import vertexIcon from '../../assets/llm-icons/vertexai-color.svg'
import zenmuxIcon from '../../assets/llm-icons/zenmux-color.svg'
import zhipuIcon from '../../assets/llm-icons/zhipu-color.svg'

interface ProviderIconEntry {
  src: typeof logoDark
  mono?: boolean
}

function resolveProviderIcon(
  providerId?: string | null,
  modelId?: string | null
): ProviderIconEntry {
  const hint = `${providerId ?? ''} ${modelId ?? ''}`.toLowerCase()
  if (hint.includes('minimax')) return { src: minimaxIcon }
  if (hint.includes('anthropic') || hint.includes('claude')) return { src: anthropicIcon }
  if (hint.includes('deepseek')) return { src: deepseekIcon }
  if (hint.includes('vertex')) return { src: vertexIcon }
  if (hint.includes('gemini') || hint.includes('google')) return { src: geminiIcon }
  if (hint.includes('kimi') || hint.includes('moonshot')) return { src: kimiIcon }
  if (hint.includes('qwen') || hint.includes('dashscope')) return { src: qwenIcon }
  if (hint.includes('zhipu') || hint.includes('glm')) return { src: zhipuIcon }
  if (hint.includes('stepfun') || hint.includes('step-')) return { src: stepfunIcon }
  if (hint.includes('zenmux')) return { src: zenmuxIcon }
  if (hint.includes('silicon')) return { src: siliconIcon }
  if (hint.includes('ppio')) return { src: ppioIcon }
  if (hint.includes('aihubmix')) return { src: aihubmixIcon }
  if (hint.includes('newapi') || hint.includes('new-api')) return { src: newapiIcon, mono: true }
  if (hint.includes('openrouter')) return { src: openrouterIcon, mono: true }
  if (hint.includes('ollama')) return { src: ollamaIcon, mono: true }
  if (hint.includes('grok') || hint.includes('xai')) return { src: grokIcon, mono: true }
  if (hint.includes('openai') || hint.includes('gpt') || hint.includes('chatgpt')) {
    return { src: openaiIcon, mono: true }
  }
  return { src: logoDark }
}

export interface ProviderIconProps {
  providerId?: string | null
  modelId?: string | null
  size?: number
  class?: string
  style?: StyleProp<ImageStyle>
}

export function ProviderIcon(props: ProviderIconProps) {
  const size = () => props.size ?? 16
  const entry = () => resolveProviderIcon(props.providerId, props.modelId)

  return (
    <Image
      src={entry().src}
      class={props.class ?? 'rounded-sm shrink-0'}
      style={[
        {
          width: size(),
          height: size(),
          ...(entry().mono ? { tintColor: token('foreground') } : {})
        },
        props.style
      ]}
    />
  )
}
