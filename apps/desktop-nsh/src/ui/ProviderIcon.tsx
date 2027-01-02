import { Image, token, type ImageStyle, type StyleProp } from 'nsh'
import { isDarkAppearance } from '../stores/app'
import morseDarkIcon from '../../assets/llm-icons/morse-dark.svg'
import logoDark from '../../assets/logo-dark.png'
import _302aiIcon from '../../assets/llm-icons/302ai.svg'
import adobeColorIcon from '../../assets/llm-icons/adobe-color.svg'
import aigrowIcon from '../../assets/llm-icons/aigrow.svg'
import aihubmixColorIcon from '../../assets/llm-icons/aihubmix.png'
import ainestraIcon from '../../assets/llm-icons/ainestra.svg'
import airubIcon from '../../assets/llm-icons/airub.svg'
import aistupidlevelIcon from '../../assets/llm-icons/aistupidlevel.svg'
import dashscopeColorIcon from '../../assets/llm-icons/alibabacloud-color.svg'
import amdIcon from '../../assets/llm-icons/amd.svg'
import amuxaiIcon from '../../assets/llm-icons/amuxai.svg'
import anonrouterIcon from '../../assets/llm-icons/anonrouter.svg'
import apiRouteIcon from '../../assets/llm-icons/api-route.svg'
import apimartIcon from '../../assets/llm-icons/apimart.png'
import apimodelsIcon from '../../assets/llm-icons/apimodels.png'
import apistoreIcon from '../../assets/llm-icons/apistore.svg'
import apivaleIcon from '../../assets/llm-icons/apivale.svg'
import assetfeedIcon from '../../assets/llm-icons/assetfeed.svg'
import astraflowIcon from '../../assets/llm-icons/astraflow.png'
import astrlinkIcon from '../../assets/llm-icons/astrlink.svg'
import atlaraIcon from '../../assets/llm-icons/atlara.svg'
import atlascloudIcon from '../../assets/llm-icons/atlascloud.svg'
import atmorouterIcon from '../../assets/llm-icons/atmorouter.svg'
import awsBedrockIcon from '../../assets/llm-icons/aws-bedrock.svg'
import azureOpenaiColorIcon from '../../assets/llm-icons/azure-color.svg'
import bullmodelIcon from '../../assets/llm-icons/bullmodel.svg'
import aiApiNetworkIcon from '../../assets/llm-icons/aiapi-network.svg'
import beatapiIcon from '../../assets/llm-icons/beatapi.svg'
import bf16Icon from '../../assets/llm-icons/bf16.svg'
import brocodingIcon from '../../assets/llm-icons/brocoding.svg'
import burncloudColorIcon from '../../assets/llm-icons/burncloud-color.svg'
import chatgptColorIcon from '../../assets/llm-icons/chatgpt.svg'
import cheapaimodelIcon from '../../assets/llm-icons/cheapaimodel.svg'
import cheaperInferenceIcon from '../../assets/llm-icons/cheaper-inference.svg'
import cherryinColorIcon from '../../assets/llm-icons/cherryin-color.png'
import claudeColorIcon from '../../assets/llm-icons/claude-color.svg'
import cloudflareColorIcon from '../../assets/llm-icons/cloudflare-color.svg'
import cloudgpuIcon from '../../assets/llm-icons/cloudgpu.svg'
import cysuoIcon from '../../assets/llm-icons/cysuo.svg'
import deepseekColorIcon from '../../assets/llm-icons/deepseek-color.svg'
import demonrouteColorIcon from '../../assets/llm-icons/demonroute.svg'
import dimcodeColorIcon from '../../assets/llm-icons/dimcode.svg'
import dory2MetalIcon from '../../assets/llm-icons/dory2-metal.svg'
import doubaoColorIcon from '../../assets/llm-icons/doubao-color.svg'
import voightIcon from '../../assets/llm-icons/voight.svg'
import oaklmIcon from '../../assets/llm-icons/oaklm.svg'
import llmhubIcon from '../../assets/llm-icons/llmhub.svg'
import nodecodeIcon from '../../assets/llm-icons/nodecode.svg'
import tokenDanceIcon from '../../assets/llm-icons/tokendance.svg'
import quicksilverProIcon from '../../assets/llm-icons/quicksilverpro.svg'
import stochedgeIcon from '../../assets/llm-icons/stochedge.svg'
import lxmoneIcon from '../../assets/llm-icons/lxmone.svg'
import traceEngineIcon from '../../assets/llm-icons/trace-engine.svg'
import haryaiIcon from '../../assets/llm-icons/haryai.svg'
import spicyapiIcon from '../../assets/llm-icons/spicyapi.svg'
import sidehopIcon from '../../assets/llm-icons/sidehop.svg'
import droprouterIcon from '../../assets/llm-icons/droprouter.svg'
import fireworksColorIcon from '../../assets/llm-icons/fireworks-color.svg'
import fluenceIcon from '../../assets/llm-icons/fluence.svg'
import futureinfraIcon from '../../assets/llm-icons/futureinfra.svg'
import geminiColorIcon from '../../assets/llm-icons/gemini-color.svg'
import genmagicIcon from '../../assets/llm-icons/genmagic.svg'
import githubColorIcon from '../../assets/llm-icons/github.svg'
import googleColorIcon from '../../assets/llm-icons/google-color.svg'
import greenptColorIcon from '../../assets/llm-icons/greenpt.svg'
import grokColorIcon from '../../assets/llm-icons/grok.svg'
import groqColorIcon from '../../assets/llm-icons/groq.svg'
import gutsverseIcon from '../../assets/llm-icons/gutsverse.svg'
import heabsyIcon from '../../assets/llm-icons/heabsy.svg'
import hopbaseIcon from '../../assets/llm-icons/hopbase.svg'
import hopscotchIcon from '../../assets/llm-icons/hopscotch.svg'
import huggingfaceColorIcon from '../../assets/llm-icons/huggingface-color.svg'
import hunyuanColorIcon from '../../assets/llm-icons/hunyuan-color.svg'
import impactRelayIcon from '../../assets/llm-icons/impact-relay.svg'
import inferIcon from '../../assets/llm-icons/infer.svg'
import inferencenetIcon from '../../assets/llm-icons/inferencenet.svg'
import jembatanaiIcon from '../../assets/llm-icons/jembatanai.svg'
import jiekouColorIcon from '../../assets/llm-icons/jiekou-color.svg'
import kimiColorIcon from '../../assets/llm-icons/kimi-color.svg'
import kunavoIcon from '../../assets/llm-icons/kunavo.svg'
import lazuIcon from '../../assets/llm-icons/lazu.svg'
import litellmColorIcon from '../../assets/llm-icons/litellm.svg'
import llmbuzzIcon from '../../assets/llm-icons/llmbuzz.svg'
import llmtrIcon from '../../assets/llm-icons/llmtr.svg'
import lmstudioColorIcon from '../../assets/llm-icons/lmstudio.svg'
import lunomiIcon from '../../assets/llm-icons/lunomi.svg'
import magpieIcon from '../../assets/llm-icons/magpie.png'
import martllmIcon from '../../assets/llm-icons/martllm.svg'
import metaColorIcon from '../../assets/llm-icons/meta.svg'
import minimaxColorIcon from '../../assets/llm-icons/minimax-color.svg'
import mistralColorIcon from '../../assets/llm-icons/mistral-color.svg'
import modelscopeColorIcon from '../../assets/llm-icons/modelscope-color.svg'
import modelsellColorIcon from '../../assets/llm-icons/modelsell.png'
import moonshotColorIcon from '../../assets/llm-icons/moonshot.svg'
import morseIcon from '../../assets/llm-icons/morse.svg'
import newApiColorIcon from '../../assets/llm-icons/newapi.svg'
import novitaAiIcon from '../../assets/llm-icons/novitaai.svg'
import nvidiaColorIcon from '../../assets/llm-icons/nvidia-color.svg'
import o3fanColorIcon from '../../assets/llm-icons/o3-fan.png'
import obscurifyIcon from '../../assets/llm-icons/obscurify.svg'
import ollamaColorIcon from '../../assets/llm-icons/ollama.svg'
import openaiColorIcon from '../../assets/llm-icons/openai.svg'
import openllmIcon from '../../assets/llm-icons/openllm.svg'
import openrouterColorIcon from '../../assets/llm-icons/openrouter.svg'
import opperColorIcon from '../../assets/llm-icons/opper.svg'
import orcarouterColorIcon from '../../assets/llm-icons/orcarouter.svg'
import perplexityColorIcon from '../../assets/llm-icons/perplexity-color.svg'
import poeColorIcon from '../../assets/llm-icons/poe-color.svg'
import ppioColorIcon from '../../assets/llm-icons/ppio-color.svg'
import qingyanColorIcon from '../../assets/llm-icons/qingyan-color.svg'
import qiniuIcon from '../../assets/llm-icons/qiniu.svg'
import qwenColorIcon from '../../assets/llm-icons/qwen-color.svg'
import rapidMlxIcon from '../../assets/llm-icons/rapid-mlx.svg'
import requestyColorIcon from '../../assets/llm-icons/requesty.png'
import routerraColorIcon from '../../assets/llm-icons/routerra.svg'
import ruapiIcon from '../../assets/llm-icons/ruapi.png'
import runcrateIcon from '../../assets/llm-icons/runcrate.svg'
import rwkvColorIcon from '../../assets/llm-icons/rwkv.svg'
import scenepondIcon from '../../assets/llm-icons/scenepond.svg'
import scrokroadIcon from '../../assets/llm-icons/scrokroad.svg'
import sensenovaColorIcon from '../../assets/llm-icons/sensenova-color.svg'
import siliconcloudColorIcon from '../../assets/llm-icons/siliconcloud-color.svg'
import sparkColorIcon from '../../assets/llm-icons/spark-color.svg'
import stabilityColorIcon from '../../assets/llm-icons/stability-color.svg'
import standardcomputeIcon from '../../assets/llm-icons/standardcompute.svg'
import stepfunColorIcon from '../../assets/llm-icons/stepfun-color.svg'
import straitlyIcon from '../../assets/llm-icons/straitly.svg'
import sunoColorIcon from '../../assets/llm-icons/suno.svg'
import synapIcon from '../../assets/llm-icons/synap.svg'
import syncColorIcon from '../../assets/llm-icons/sync.svg'
import synthoraiColorIcon from '../../assets/llm-icons/synthorai.svg'
import teamorouterIcon from '../../assets/llm-icons/teamorouter.svg'
import tencentColorIcon from '../../assets/llm-icons/tencent-color.svg'
import tencentcloudColorIcon from '../../assets/llm-icons/tencentcloud-color.svg'
import tiangongColorIcon from '../../assets/llm-icons/tiangong-color.svg'
import tiiColorIcon from '../../assets/llm-icons/tii-color.svg'
import togetherColorIcon from '../../assets/llm-icons/together-color.svg'
import tokenfluxColorIcon from '../../assets/llm-icons/tokenflux-color.svg'
import tokenlabColorIcon from '../../assets/llm-icons/tokenlab.webp'
import topxaiIcon from '../../assets/llm-icons/topxai.svg'
import tripoColorIcon from '../../assets/llm-icons/tripo-color.svg'
import trustedrouterIcon from '../../assets/llm-icons/trustedrouter.svg'
import typesafeIcon from '../../assets/llm-icons/typesafe.png'
import udionColorIcon from '../../assets/llm-icons/udio-color.svg'
import uncensoredlabsIcon from '../../assets/llm-icons/uncensoredlabs.svg'
import upstageColorIcon from '../../assets/llm-icons/upstage-color.svg'
import vercelColorIcon from '../../assets/llm-icons/vercel.svg'
import vertexaiColorIcon from '../../assets/llm-icons/vertexai-color.svg'
import viduColorIcon from '../../assets/llm-icons/vidu-color.svg'
import viggleColorIcon from '../../assets/llm-icons/viggle.svg'
import vllmColorIcon from '../../assets/llm-icons/vllm-color.svg'
import voiceAiColorIcon from '../../assets/llm-icons/voiceai.svg'
import volcengineColorIcon from '../../assets/llm-icons/volcengine-color.svg'
import wallyColorIcon from '../../assets/llm-icons/wally-color.svg'
import wenxinColorIcon from '../../assets/llm-icons/wenxin-color.svg'
import wiroIcon from '../../assets/llm-icons/wiro.svg'
import workersaiColorIcon from '../../assets/llm-icons/workersai-color.svg'
import worldrouterIcon from '../../assets/llm-icons/worldrouter.svg'
import xaiColorIcon from '../../assets/llm-icons/xai.svg'
import xiaomiColorIcon from '../../assets/llm-icons/xiaomi.png'
import xinduIcon from '../../assets/llm-icons/xindu.svg'
import xiuaiIcon from '../../assets/llm-icons/xiuai.svg'
import xuanyuanColorIcon from '../../assets/llm-icons/xuanyuan-color.svg'
import xxapiIcon from '../../assets/llm-icons/xxapi.svg'
import yapiIcon from '../../assets/llm-icons/yapi.svg'
import yiColorIcon from '../../assets/llm-icons/yi-color.svg'
import zeaburColorIcon from '../../assets/llm-icons/zeabur-color.svg'
import zenmuxColorIcon from '../../assets/llm-icons/zenmux-color.svg'
import zerooneColorIcon from '../../assets/llm-icons/zeroone.svg'
import zhipuColorIcon from '../../assets/llm-icons/zhipu-color.svg'

interface ProviderIconEntry {
  src: typeof logoDark
  darkSrc?: typeof logoDark
  mono?: boolean
}

const ICON_BY_KEY: Record<string, ProviderIconEntry> = {
  'github-copilot': { src: githubColorIcon, mono: true },
  'azure-openai': { src: azureOpenaiColorIcon },
  'openai-responses': { src: openaiColorIcon, mono: true },
  'moonshot-ai': { src: moonshotColorIcon, mono: true },
  'stepfun-step-plan': { src: stepfunColorIcon },
  'step-': { src: stepfunColorIcon },
  'xiaomi-token-plan-cn': { src: xiaomiColorIcon },
  'xiaomi-token-plan-sgp': { src: xiaomiColorIcon },
  'xiaomi-token-plan-ams': { src: xiaomiColorIcon },
  'vercel-ai-gateway': { src: vercelColorIcon, mono: true },
  newapi: { src: newApiColorIcon },
  perplexity: { src: perplexityColorIcon },
  google: { src: googleColorIcon },
  'kimi-for-coding': { src: kimiColorIcon },
  kimi: { src: moonshotColorIcon, mono: true },
  'kimi-cli': { src: moonshotColorIcon, mono: true },
  'claude-acp': { src: claudeColorIcon },
  'claude-code-acp': { src: claudeColorIcon },
  'codex-acp': { src: openaiColorIcon, mono: true },
  chatgpt: { src: chatgptColorIcon, mono: true },
  dimcode: { src: dimcodeColorIcon, mono: true },
  'dimcode-acp': { src: dimcodeColorIcon, mono: true },
  o3fan: { src: o3fanColorIcon },
  cherryin: { src: cherryinColorIcon },
  'new-api': { src: newApiColorIcon },
  modelscope: { src: modelscopeColorIcon },
  '302ai': { src: _302aiIcon, mono: true },
  'alibaba-token-plan': { src: dashscopeColorIcon },
  'alibaba-token-plan-cn': { src: dashscopeColorIcon },
  alibaba: { src: dashscopeColorIcon },
  aihubmix: { src: aihubmixColorIcon },
  anonrouter: { src: anonrouterIcon, mono: true },
  typesafe: { src: typesafeIcon },
  jev: { src: typesafeIcon },
  'api-route': { src: apiRouteIcon },
  apimart: { src: apimartIcon, mono: true },
  'cheaper-inference': { src: cheaperInferenceIcon },
  dashscope: { src: dashscopeColorIcon },
  hunyuan: { src: hunyuanColorIcon },
  grok: { src: grokColorIcon, mono: true },
  groq: { src: groqColorIcon, mono: true },
  greenpt: { src: greenptColorIcon },
  'amd-developer': { src: amdIcon, mono: true },
  nvidia: { src: nvidiaColorIcon },
  huggingface: { src: huggingfaceColorIcon },
  qiniu: { src: qiniuIcon, mono: true },
  gemma: { src: googleColorIcon },
  claude: { src: claudeColorIcon },
  azure: { src: azureOpenaiColorIcon },
  deepseek: { src: deepseekColorIcon },
  lmstudio: { src: lmstudioColorIcon, mono: true },
  adobe: { src: adobeColorIcon },
  openai: { src: openaiColorIcon, mono: true },
  ollama: { src: ollamaColorIcon, mono: true },
  doubao: { src: doubaoColorIcon },
  'minimax-global': { src: minimaxColorIcon },
  minimax: { src: minimaxColorIcon },
  mistral: { src: mistralColorIcon },
  fireworks: { src: fireworksColorIcon },
  futureinfra: { src: futureinfraIcon },
  atmorouter: { src: atmorouterIcon },
  yapi: { src: yapiIcon },
  xxapi: { src: xxapiIcon, mono: true },
  llmbuzz: { src: llmbuzzIcon, mono: true },
  worldrouter: { src: worldrouterIcon, mono: true },
  apivale: { src: apivaleIcon, mono: true },
  aigrow: { src: aigrowIcon, mono: true },
  apimodels: { src: apimodelsIcon },
  zeabur: { src: zeaburColorIcon },
  zeroone: { src: zerooneColorIcon, mono: true },
  zhipu: { src: zhipuColorIcon },
  vllm: { src: vllmColorIcon },
  volcengine: { src: volcengineColorIcon },
  wenxin: { src: wenxinColorIcon },
  workersai: { src: workersaiColorIcon },
  xai: { src: xaiColorIcon, mono: true },
  xuanyuan: { src: xuanyuanColorIcon },
  yi: { src: yiColorIcon },
  udio: { src: udionColorIcon },
  upstage: { src: upstageColorIcon },
  vercel: { src: vercelColorIcon, mono: true },
  vertexai: { src: vertexaiColorIcon },
  vertex: { src: vertexaiColorIcon },
  vidu: { src: viduColorIcon },
  viggle: { src: viggleColorIcon, mono: true },
  tiangong: { src: tiangongColorIcon },
  tii: { src: tiiColorIcon },
  together: { src: togetherColorIcon },
  tripo: { src: tripoColorIcon },
  stepfun: { src: stepfunColorIcon },
  suno: { src: sunoColorIcon, mono: true },
  sync: { src: syncColorIcon, mono: true },
  tencent: { src: tencentColorIcon },
  tencentcloud: { src: tencentcloudColorIcon },
  rwkv: { src: rwkvColorIcon, mono: true },
  sensenova: { src: sensenovaColorIcon },
  silicon: { src: siliconcloudColorIcon },
  spark: { src: sparkColorIcon },
  stability: { src: stabilityColorIcon },
  ppio: { src: ppioColorIcon },
  tokenflux: { src: tokenfluxColorIcon },
  tokenlab: { src: tokenlabColorIcon },
  qingyan: { src: qingyanColorIcon },
  qwen: { src: qwenColorIcon },
  moonshot: { src: moonshotColorIcon, mono: true },
  openrouter: { src: openrouterColorIcon, mono: true },
  atlascloud: { src: atlascloudIcon, mono: true },
  requesty: { src: requestyColorIcon },
  litellm: { src: litellmColorIcon },
  'rapid-mlx': { src: rapidMlxIcon, mono: true },
  'dory2-metal': { src: dory2MetalIcon },
  openllm: { src: openllmIcon, mono: true },
  opper: { src: opperColorIcon, mono: true },
  trustedrouter: { src: trustedrouterIcon, mono: true },
  standardcompute: { src: standardcomputeIcon, mono: true },
  aistupidlevel: { src: aistupidlevelIcon, mono: true },
  runcrate: { src: runcrateIcon, mono: true },
  cloudgpu: { src: cloudgpuIcon, mono: true },
  wally: { src: wallyColorIcon },
  uberllm: { src: martllmIcon },
  wiro: { src: wiroIcon, mono: true },
  cheapaimodel: { src: cheapaimodelIcon },
  jembatanai: { src: jembatanaiIcon },
  synap: { src: synapIcon },
  apistore: { src: apistoreIcon },
  llmtr: { src: llmtrIcon, mono: true },
  teamorouter: { src: teamorouterIcon },
  straitly: { src: straitlyIcon, mono: true },
  morse: { src: morseIcon, darkSrc: morseDarkIcon },
  'impact-relay': { src: impactRelayIcon, mono: true },
  brocoding: { src: brocodingIcon },
  ruapi: { src: ruapiIcon },
  airub: { src: airubIcon },
  xiuai: { src: xiuaiIcon },
  fluence: { src: fluenceIcon },
  heabsy: { src: heabsyIcon },
  hopscotch: { src: hopscotchIcon },
  amuxai: { src: amuxaiIcon, mono: true },
  inferencenet: { src: inferencenetIcon },
  bf16: { src: bf16Icon },
  kunavo: { src: kunavoIcon },
  hopbase: { src: hopbaseIcon },
  scrokroad: { src: scrokroadIcon },
  bullmodel: { src: bullmodelIcon },
  'aiapi-network': { src: aiApiNetworkIcon },
  beatapi: { src: beatapiIcon, mono: true },
  gutsverse: { src: gutsverseIcon, mono: true },
  ainestra: { src: ainestraIcon, mono: true },
  xindu: { src: xinduIcon },
  atlara: { src: atlaraIcon },
  genmagic: { src: genmagicIcon },
  lazu: { src: lazuIcon, mono: true },
  assetfeed: { src: assetfeedIcon, mono: true },
  cysuo: { src: cysuoIcon },
  topxai: { src: topxaiIcon },
  lunomi: { src: lunomiIcon },
  uncensoredlabs: { src: uncensoredlabsIcon },
  obscurify: { src: obscurifyIcon, mono: true },
  demonroute: { src: demonrouteColorIcon, mono: true },
  orcarouter: { src: orcarouterColorIcon },
  synthorai: { src: synthoraiColorIcon },
  routerra: { src: routerraColorIcon },
  modelsell: { src: modelsellColorIcon },
  poe: { src: poeColorIcon },
  gemini: { src: geminiColorIcon },
  github: { src: githubColorIcon, mono: true },
  anthropic: { src: claudeColorIcon },
  gpt: { src: openaiColorIcon, mono: true },
  o1: { src: openaiColorIcon, mono: true },
  o3: { src: openaiColorIcon, mono: true },
  llama: { src: metaColorIcon, mono: true },
  o4: { src: openaiColorIcon, mono: true },
  glm: { src: zhipuColorIcon },
  cloudflare: { src: cloudflareColorIcon },
  'workers-ai': { src: cloudflareColorIcon },
  meta: { src: metaColorIcon, mono: true },
  'aws-bedrock': { src: awsBedrockIcon, mono: true },
  jiekou: { src: jiekouColorIcon },
  zenmux: { src: zenmuxColorIcon, mono: true },
  burncloud: { src: burncloudColorIcon },
  xiaomi: { src: xiaomiColorIcon },
  voiceai: { src: voiceAiColorIcon, mono: true },
  novita: { src: novitaAiIcon, mono: true },
  novitaai: { src: novitaAiIcon, mono: true },
  'novita.ai': { src: novitaAiIcon, mono: true },
  astraflow: { src: astraflowIcon },
  'astraflow-cn': { src: astraflowIcon },
  astrlink: { src: astrlinkIcon },
  magpie: { src: magpieIcon },
  infer: { src: inferIcon, mono: true },
  scenepond: { src: scenepondIcon, mono: true },
  oaklm: { src: oaklmIcon, mono: true },
  llmhub: { src: llmhubIcon },
  nodecode: { src: nodecodeIcon },
  tokendance: { src: tokenDanceIcon },
  quicksilverpro: { src: quicksilverProIcon },
  stochedge: { src: stochedgeIcon },
  lxmone: { src: lxmoneIcon },
  'trace-engine': { src: traceEngineIcon },
  'nodecode-cyber-v1': { src: nodecodeIcon },
  haryai: { src: haryaiIcon, mono: true },
  spicyapi: { src: spicyapiIcon, mono: true },
  sidehop: { src: sidehopIcon },
  voight: { src: voightIcon, mono: true },
  droprouter: { src: droprouterIcon, mono: true }
}

const ICON_CANDIDATE_KEYS = Object.keys(ICON_BY_KEY)
const STRICT_PREFIX_ICON_KEYS = new Set([
  'infer',
  'bf16',
  'beatapi',
  'ainestra',
  'scenepond',
  'droprouter',
  'voight',
  'spicyapi',
  'aiapi-network',
  'quicksilverpro',
  'stochedge',
  'lxmone',
  'llmhub',
  'nodecode',
  'nodecode-cyber-v1',
  'haryai',
  'oaklm'
])

function resolveIconForSource(source?: string | null): ProviderIconEntry | undefined {
  const normalizedSource = source?.trim().toLowerCase()
  if (!normalizedSource) {
    return undefined
  }

  const route = normalizedSource.match(/^(ainestra|spicyapi)\//)?.[1]
  const model = route ? normalizedSource.slice(route.length + 1) : normalizedSource
  if (route && model.startsWith(`${route}/`)) return ICON_BY_KEY[route]
  if (Object.hasOwn(ICON_BY_KEY, model)) {
    return ICON_BY_KEY[model]
  }

  const matchedKey = ICON_CANDIDATE_KEYS.find((key) =>
    STRICT_PREFIX_ICON_KEYS.has(key) ? model.startsWith(`${key}/`) : model.includes(key)
  )
  if (matchedKey) return ICON_BY_KEY[matchedKey]
  return route ? ICON_BY_KEY[route] : undefined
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
      src={isDarkAppearance() ? (entry().darkSrc ?? entry().src) : entry().src}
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
