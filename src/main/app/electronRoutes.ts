import { BrowserWindow, type IpcMain, type IpcMainInvokeEvent } from 'electron'
import { DEEPCHAT_ROUTE_INVOKE_CHANNEL } from '@shared/contracts/channels'
import type { AuthorizeRendererIpc } from '@/app/rendererIpcSecurity'
import { dispatchDeepchatRoute, type RouteDispatcher } from '@/routes'
import { createRendererRouteContext } from '@/routes/routeRegistry'

export function registerDeepchatRoutes(
  ipcMain: IpcMain,
  dispatcher: RouteDispatcher,
  authorize: AuthorizeRendererIpc
): void {
  ipcMain.removeHandler(DEEPCHAT_ROUTE_INVOKE_CHANNEL)
  ipcMain.handle(
    DEEPCHAT_ROUTE_INVOKE_CHANNEL,
    async (event: IpcMainInvokeEvent, routeName: string, rawInput: unknown) => {
      authorize(event, routeName)
      return await dispatchDeepchatRoute(
        dispatcher,
        routeName,
        rawInput,
        createRendererRouteContext(
          event.sender.id,
          BrowserWindow.fromWebContents(event.sender)?.id ?? null
        )
      )
    }
  )
}
