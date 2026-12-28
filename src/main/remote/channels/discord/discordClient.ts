type DiscordGatewayResponse = {
  url?: string
}

type DiscordUserResponse = {
  id?: string | number
  username?: string
  global_name?: string | null
}

type DiscordMessageResponse = {
  id?: string | number
}

export interface DiscordBotIdentity {
  id: string
  username?: string
  displayName?: string
}

export interface DiscordSlashCommandOption {
  type: 3
  name: string
  description: string
  required?: boolean
}

export interface DiscordSlashCommandDefinition {
  name: string
  description: string
  options?: DiscordSlashCommandOption[]
}

export class DiscordApiRequestError extends Error {
  constructor(
    readonly status: number,
    message: string,
    /** Seconds until the next try, when the request was rate limited. */
    readonly retryAfter: number | null = null
  ) {
    super(message)
    this.name = 'DiscordApiRequestError'
  }
}

const DISCORD_API_BASE_URL = 'https://discord.com/api/v10'
const DISCORD_REQUEST_TIMEOUT_MS = 35_000
const MAX_RATE_LIMIT_RETRIES = 3
const MAX_RETRY_AFTER_SEC = 60

const getRetryAfter = async (response: Response): Promise<number | null> => {
  if (response.status !== 429) {
    return null
  }

  const body = (await response
    .clone()
    .json()
    .catch(() => null)) as { retry_after?: number } | null
  const seconds = Number(body?.retry_after ?? response.headers.get('Retry-After') ?? Number.NaN)
  return seconds >= 0 ? seconds : null
}

/** Ends early when the client is closed. False then, because nobody waits for the message anymore. */
const waitToRetry = async (ms: number, closed: AbortSignal): Promise<boolean> => {
  if (!closed.aborted) {
    await new Promise<void>((resolve) => {
      const finish = (): void => {
        clearTimeout(timer)
        closed.removeEventListener('abort', finish)
        resolve()
      }
      const timer = setTimeout(finish, ms)
      closed.addEventListener('abort', finish)
    })
  }
  return !closed.aborted
}

const normalizeResponseError = async (response: Response): Promise<string> => {
  const fallback = `${response.status} ${response.statusText}`.trim()

  try {
    const data = (await response.json()) as {
      message?: string
      error?: string
    }
    const message = data.message?.trim() || data.error?.trim()
    if (message) {
      return message
    }
  } catch {}

  return fallback || 'Discord API request failed.'
}

const createTextPayload = (content: string) => ({
  content,
  allowed_mentions: {
    parse: []
  }
})

export class DiscordClient {
  private readonly closed = new AbortController()

  constructor(
    private readonly credentials: {
      botToken: string
    }
  ) {}

  /** Requests that wait for a rate limit fail at once, and no new ones are sent. */
  close(): void {
    this.closed.abort()
  }

  getBotToken(): string {
    return this.credentials.botToken
  }

  async probeBot(): Promise<DiscordBotIdentity> {
    const response = await this.request('/users/@me', {
      method: 'GET'
    })

    const data = (await response.json()) as DiscordUserResponse
    const id = data.id === undefined ? '' : String(data.id).trim()
    if (!id) {
      throw new Error('Discord bot ID is missing from the users/@me response.')
    }

    return {
      id,
      username: data.username?.trim() || undefined,
      displayName: data.global_name?.trim() || undefined
    }
  }

  async getGatewayUrl(): Promise<string> {
    const response = await this.request('/gateway/bot', {
      method: 'GET'
    })

    const data = (await response.json()) as DiscordGatewayResponse
    this.closed.signal.throwIfAborted()
    const url = data.url?.trim()
    if (!url) {
      throw new Error('Discord gateway URL is missing from the response.')
    }

    return url
  }

  async registerCommands(
    applicationId: string,
    commands: DiscordSlashCommandDefinition[]
  ): Promise<void> {
    await this.request(`/applications/${encodeURIComponent(applicationId)}/commands`, {
      method: 'PUT',
      body: JSON.stringify(commands)
    })
  }

  async sendMessage(channelId: string, content: string): Promise<string | null> {
    const response = await this.send(`/channels/${encodeURIComponent(channelId)}/messages`, {
      method: 'POST',
      body: JSON.stringify(createTextPayload(content))
    })

    const data = (await response.json()) as DiscordMessageResponse
    const messageId = data.id === undefined ? '' : String(data.id).trim()
    return messageId || null
  }

  async sendImage(
    channelId: string,
    filePath: string,
    content: string = ''
  ): Promise<string | null> {
    const fileBuffer = await import('node:fs/promises').then((fs) => fs.readFile(filePath))
    const fileName = filePath.split(/[\\/]/).pop() || 'image'
    const form = new FormData()
    form.set(
      'payload_json',
      JSON.stringify({
        content,
        allowed_mentions: {
          parse: []
        },
        attachments: [
          {
            id: 0,
            filename: fileName
          }
        ]
      })
    )
    form.set('files[0]', new Blob([fileBuffer]), fileName)

    const response = await this.send(`/channels/${encodeURIComponent(channelId)}/messages`, {
      method: 'POST',
      body: form
    })

    const data = (await response.json()) as DiscordMessageResponse
    const messageId = data.id === undefined ? '' : String(data.id).trim()
    return messageId || null
  }

  async updateMessage(channelId: string, messageId: string, content: string): Promise<void> {
    await this.send(
      `/channels/${encodeURIComponent(channelId)}/messages/${encodeURIComponent(messageId)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(createTextPayload(content))
      }
    )
  }

  async deleteMessage(channelId: string, messageId: string): Promise<void> {
    await this.send(
      `/channels/${encodeURIComponent(channelId)}/messages/${encodeURIComponent(messageId)}`,
      {
        method: 'DELETE'
      }
    )
  }

  async sendTypingIndicator(channelId: string): Promise<void> {
    await this.request(`/channels/${encodeURIComponent(channelId)}/typing`, {
      method: 'POST'
    })
  }

  async deferInteractionResponse(interactionId: string, interactionToken: string): Promise<void> {
    await this.send(
      `/interactions/${encodeURIComponent(interactionId)}/${encodeURIComponent(interactionToken)}/callback`,
      {
        method: 'POST',
        body: JSON.stringify({
          type: 5
        })
      },
      'none'
    )
  }

  async editOriginalInteractionResponse(
    applicationId: string,
    interactionToken: string,
    content: string
  ): Promise<void> {
    await this.send(
      `/webhooks/${encodeURIComponent(applicationId)}/${encodeURIComponent(interactionToken)}/messages/@original`,
      {
        method: 'PATCH',
        body: JSON.stringify(createTextPayload(content))
      },
      'none'
    )
  }

  async sendInteractionFollowup(
    applicationId: string,
    interactionToken: string,
    content: string
  ): Promise<void> {
    await this.send(
      `/webhooks/${encodeURIComponent(applicationId)}/${encodeURIComponent(interactionToken)}`,
      {
        method: 'POST',
        body: JSON.stringify(createTextPayload(content))
      },
      'none'
    )
  }

  // Discord says how long to wait. Giving up instead would drop the rest of an answer.
  private async send(
    path: string,
    init: RequestInit,
    auth: 'bot' | 'none' = 'bot'
  ): Promise<Response> {
    for (let attempt = 1; ; attempt += 1) {
      try {
        return await this.request(path, init, auth)
      } catch (error) {
        const retryAfter = error instanceof DiscordApiRequestError ? error.retryAfter : null
        if (
          retryAfter === null ||
          retryAfter > MAX_RETRY_AFTER_SEC ||
          attempt > MAX_RATE_LIMIT_RETRIES ||
          !(await waitToRetry(Math.ceil(retryAfter * 1000), this.closed.signal))
        ) {
          throw error
        }
      }
    }
  }

  private async request(
    path: string,
    init: RequestInit,
    auth: 'bot' | 'none' = 'bot'
  ): Promise<Response> {
    const isFormData = typeof FormData !== 'undefined' && init.body instanceof FormData
    const headers: Record<string, string> = isFormData ? {} : { 'Content-Type': 'application/json' }

    if (auth === 'bot') {
      headers.Authorization = `Bot ${this.credentials.botToken}`
    }

    if (this.closed.signal.aborted) {
      throw new Error('Discord client is closed.')
    }

    const signals = [this.closed.signal, AbortSignal.timeout(DISCORD_REQUEST_TIMEOUT_MS)]
    if (init.signal) signals.push(init.signal)
    const response = await fetch(`${DISCORD_API_BASE_URL}${path}`, {
      ...init,
      signal: AbortSignal.any(signals),
      headers: {
        ...headers,
        ...(init.headers as Record<string, string> | undefined)
      }
    })

    if (!response.ok) {
      const retryAfter = await getRetryAfter(response)
      throw new DiscordApiRequestError(
        response.status,
        await normalizeResponseError(response),
        retryAfter
      )
    }

    return response
  }
}
