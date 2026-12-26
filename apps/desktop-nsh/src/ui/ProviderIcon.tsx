import { Image, token, type ImageStyle, type StyleProp } from 'nsh'
import logoDark from '../../assets/logo-dark.png'
import aihubmixIcon from '../../assets/llm-icons/aihubmix.png'
import ainestraIcon from '../../assets/llm-icons/ainestra.svg'
import anthropicIcon from '../../assets/llm-icons/claude-color.svg'
import beatapiIcon from '../../assets/llm-icons/beatapi.svg'
import deepseekIcon from '../../assets/llm-icons/deepseek-color.svg'
import dory2MetalIcon from '../../assets/llm-icons/dory2-metal.svg'
import fluenceIcon from '../../assets/llm-icons/fluence.svg'
import geminiIcon from '../../assets/llm-icons/gemini-color.svg'
import grokIcon from '../../assets/llm-icons/grok.svg'
import gutsverseIcon from '../../assets/llm-icons/gutsverse.svg'
import kimiIcon from '../../assets/llm-icons/kimi-color.svg'
import minimaxIcon from '../../assets/llm-icons/minimax-color.svg'
import newapiIcon from '../../assets/llm-icons/newapi.svg'
import ollamaIcon from '../../assets/llm-icons/ollama.svg'
import openaiIcon from '../../assets/llm-icons/openai.svg'
import openrouterIcon from '../../assets/llm-icons/openrouter.svg'
import ppioIcon from '../../assets/llm-icons/ppio-color.svg'
import qwenIcon from '../../assets/llm-icons/qwen-color.svg'
import scenepondIcon from '../../assets/llm-icons/scenepond.svg'
import siliconIcon from '../../assets/llm-icons/siliconcloud-color.svg'
import stepfunIcon from '../../assets/llm-icons/stepfun-color.svg'
import vertexIcon from '../../assets/llm-icons/vertexai-color.svg'
import xinduIcon from '../../assets/llm-icons/xindu.svg'
import zenmuxIcon from '../../assets/llm-icons/zenmux-color.svg'
import zhipuIcon from '../../assets/llm-icons/zhipu-color.svg'

interface ProviderIconEntry {
  src: typeof logoDark
  mono?: boolean
}

const ICON_BY_KEY: Record<string, ProviderIconEntry> = {
  minimax: { src: minimaxIcon },
  anthropic: { src: anthropicIcon },
  claude: { src: anthropicIcon },
  deepseek: { src: deepseekIcon },
  vertex: { src: vertexIcon },
  gemini: { src: geminiIcon },
  google: { src: geminiIcon },
  kimi: { src: kimiIcon },
  moonshot: { src: kimiIcon },
  qwen: { src: qwenIcon },
  dashscope: { src: qwenIcon },
  zhipu: { src: zhipuIcon },
  glm: { src: zhipuIcon },
  stepfun: { src: stepfunIcon },
  'step-': { src: stepfunIcon },
  zenmux: { src: zenmuxIcon },
  silicon: { src: siliconIcon },
  ppio: { src: ppioIcon },
  aihubmix: { src: aihubmixIcon },
  newapi: { src: newapiIcon, mono: true },
  'new-api': { src: newapiIcon, mono: true },
  openrouter: { src: openrouterIcon, mono: true },
  ollama: { src: ollamaIcon, mono: true },
  grok: { src: grokIcon, mono: true },
  xai: { src: grokIcon, mono: true },
  openai: { src: openaiIcon, mono: true },
  gpt: { src: openaiIcon, mono: true },
  chatgpt: { src: openaiIcon, mono: true },
  'dory2-metal': { src: dory2MetalIcon },
  fluence: { src: fluenceIcon },
  xindu: { src: xinduIcon },
  gutsverse: { src: gutsverseIcon, mono: true },
  beatapi: { src: beatapiIcon, mono: true },
  ainestra: { src: ainestraIcon, mono: true },
  scenepond: { src: scenepondIcon, mono: true }
}

const ICON_CANDIDATE_KEYS = Object.keys(ICON_BY_KEY)
const STRICT_PREFIX_ICON_KEYS = new Set(['infer', 'bf16', 'beatapi', 'ainestra', 'scenepond'])

function resolveIconForSource(source?: string | null): ProviderIconEntry | undefined {
  const normalizedSource = source?.trim().toLowerCase()
  if (!normalizedSource) {
    return undefined
  }

  if (Object.hasOwn(ICON_BY_KEY, normalizedSource)) {
    return ICON_BY_KEY[normalizedSource]
  }

  if (normalizedSource.startsWith('ainestra/')) {
    const remainder = normalizedSource.slice('ainestra/'.length)
    return remainder && !remainder.startsWith('ainestra/')
      ? (resolveIconForSource(remainder) ?? ICON_BY_KEY.ainestra)
      : ICON_BY_KEY.ainestra
  }

  const matchedKey = ICON_CANDIDATE_KEYS.find((key) =>
    STRICT_PREFIX_ICON_KEYS.has(key)
      ? normalizedSource === key || normalizedSource.startsWith(`${key}/`)
      : normalizedSource.includes(key)
  )
  return matchedKey ? ICON_BY_KEY[matchedKey] : undefined
}

export function resolveProviderIcon(
  providerId?: string | null,
  modelId?: string | null
): ProviderIconEntry {
  return resolveIconForSource(modelId) ?? resolveIconForSource(providerId) ?? { src: logoDark }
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
