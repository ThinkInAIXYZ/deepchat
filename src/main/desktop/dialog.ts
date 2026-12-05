import logger from '@shared/logger'
import type {
  DialogRequest,
  DialogRequestParams,
  DialogResponse,
  DialogServicePort
} from '@shared/types/dialog'
import type { DeepchatEventPublisher } from '@shared/contracts/events'
import { nanoid } from 'nanoid'

export class DialogService implements DialogServicePort {
  private pendingDialogs = new Map<
    string,
    {
      resolve: (response: string) => void
      reject: (error: Error) => void
    }
  >()

  constructor(private readonly publishEvent: DeepchatEventPublisher) {}

  async showDialog(request: DialogRequestParams): Promise<string> {
    if (!request.title) {
      throw new Error('Dialog title is required')
    }
    if (Array.isArray(request.buttons) && request.buttons.filter((btn) => btn.default).length > 1) {
      throw new Error('Dialog buttons cannot have more than one default button')
    }
    return new Promise((resolve, reject) => {
      try {
        const finalRequest: DialogRequest = {
          id: nanoid(8),
          title: request.title,
          description: request.description,
          i18n: !!request.i18n,
          icon: request.icon,
          buttons: request.buttons ?? [{ key: 'ok', label: 'OK' }],
          timeout: request.timeout ?? 0
        }
        this.pendingDialogs.set(finalRequest.id, { resolve, reject })
        try {
          this.publishEvent('dialog.requested', {
            ...finalRequest,
            version: Date.now()
          })
        } catch (error) {
          this.pendingDialogs.delete(finalRequest.id)
          reject(error)
        }
      } catch (err) {
        console.error('[Dialog] Error in showDialog:', err)
        reject(err)
      }
    })
  }

  async handleDialogResponse(response: DialogResponse): Promise<void> {
    if (this.pendingDialogs.has(response.id)) {
      logger.info('[Dialog] response received:', response)
      const pendingDialog = this.pendingDialogs.get(response.id)
      this.pendingDialogs.delete(response.id)
      pendingDialog?.resolve(response.button)
    }
  }

  async handleDialogError(id: string): Promise<void> {
    if (this.pendingDialogs.has(id)) {
      console.warn(`[Dialog] Error handling dialog with id: ${id}`)
      const pendingDialog = this.pendingDialogs.get(id)
      this.pendingDialogs.delete(id)
      pendingDialog?.reject(new Error(`Dialog with id ${id} was cancelled`))
    }
  }
}
