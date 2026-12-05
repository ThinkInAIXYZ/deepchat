export type JevQuestionType = 'choice' | 'score' | 'noul'

export type JevChoiceQuestion = {
  type: 'choice'
  instructions: string
  criteria: Record<string, string | null>
}

export type JevScoreQuestion = {
  type: 'score'
  instructions: string
  criteria: string[]
}

export type JevNoulQuestion = {
  type: 'noul'
  instructions: string
  criteria?: Record<string, string>
}

export type JevQuestion = JevChoiceQuestion | JevScoreQuestion | JevNoulQuestion

export type JevChoiceAnswer = {
  type: 'choice'
  choice: string
  confidence: number
  probabilities: Record<string, number>
}

export type JevScoreAnswer = {
  type: 'score'
  score: number
  confidence: number
  legend: Record<string, string>
  probabilities: Record<string, number>
}

export type JevNoulAnswer = {
  type: 'noul'
  noul: number
}

export type JevAnswer = JevChoiceAnswer | JevScoreAnswer | JevNoulAnswer

export type JevUsage = {
  input_tokens?: number
  output_tokens?: number
}

export type JevJudgmentResult = {
  model: string
  answers: Record<string, JevAnswer>
  usage?: JevUsage
}

export type JevJudgmentRequest = {
  state: unknown
  questions: Record<string, JevQuestion>
  model: string
}

export function isJevChoiceAnswer(answer: JevAnswer): answer is JevChoiceAnswer {
  return answer.type === 'choice'
}

export function isJevNoulAnswer(answer: JevAnswer): answer is JevNoulAnswer {
  return answer.type === 'noul'
}

const JEV_MODEL_NAMESPACE = 'typesafe/jev'
const JEV_MODEL_FAMILY = 'jev'

export function isJevJudgmentModelId(modelId: string): boolean {
  const normalized = modelId.trim().toLowerCase()
  return (
    normalized === JEV_MODEL_NAMESPACE ||
    normalized === JEV_MODEL_FAMILY ||
    normalized.startsWith(`${JEV_MODEL_FAMILY}-`) ||
    normalized.startsWith(`${JEV_MODEL_NAMESPACE}-`)
  )
}
