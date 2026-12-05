import { clipboard, nativeImage, type IpcMain } from 'electron'
import { CLIPBOARD_IPC_CHANNELS } from '@shared/clipboardChannels'
import type { AuthorizeRendererIpc } from './rendererIpcSecurity'

export function registerClipboardIpc(ipcMain: IpcMain, authorize: AuthorizeRendererIpc): void {
  ipcMain.handle(CLIPBOARD_IPC_CHANNELS.WRITE_TEXT, (event, text: string) => {
    authorize(event)
    clipboard.writeText(text)
  })

  ipcMain.handle(CLIPBOARD_IPC_CHANNELS.WRITE_IMAGE, (event, dataUrl: string) => {
    authorize(event)
    const image = nativeImage.createFromDataURL(dataUrl)
    if (image.isEmpty()) {
      throw new Error('Image data cannot be copied to clipboard')
    }
    clipboard.writeImage(image)
  })

  ipcMain.handle(CLIPBOARD_IPC_CHANNELS.READ_TEXT, (event) => {
    authorize(event)
    return clipboard.readText()
  })
}
