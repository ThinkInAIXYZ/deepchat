import { signal, Text, View } from 'nsh'
import {
  checkForUpdate,
  downloadUpdate,
  installAndRestart,
  installOnQuit,
  shellInfo,
  type AppUpdate
} from 'nsh/updater'
import { Badge, Button, InlineError, pushToast } from '../../ui'

export function UpdateManager() {
  const checking = signal(false)
  const downloading = signal(false)
  const downloaded = signal(false)
  const progressText = signal<string | null>(null)
  const available = signal<AppUpdate | null>(null)
  const statusText = signal<string>('Up to date or running in local dev mode.')
  const errorText = signal<string | null>(null)
  let abortController: AbortController | null = null

  let runtimeLabel = 'nsh'
  try {
    const info = shellInfo()
    runtimeLabel = `NSH ${info.nshVersion}${info.version ? ` · Shell ${info.version}` : ''}`
  } catch {
    runtimeLabel = 'NSH Development Runtime'
  }

  const handleCheck = async () => {
    checking.set(true)
    errorText.set(null)
    try {
      const result = await checkForUpdate()
      available.set(result)
      if (result) {
        statusText.set(`Update available: v${result.version}`)
      } else {
        statusText.set('DeepChat is up to date.')
      }
    } catch (err) {
      errorText.set(err instanceof Error ? err.message : String(err))
    } finally {
      checking.set(false)
    }
  }

  const handleDownload = async () => {
    downloading.set(true)
    errorText.set(null)
    abortController = new AbortController()
    try {
      await downloadUpdate(
        (prog) => {
          const pct =
            prog.total && prog.total > 0 ? Math.round((prog.received / prog.total) * 100) : null
          progressText.set(
            pct !== null
              ? `Downloading... ${pct}% (${Math.round(prog.received / 1024)} KB)`
              : `Downloading... ${Math.round(prog.received / 1024)} KB`
          )
        },
        { signal: abortController.signal }
      )
      downloaded.set(true)
      progressText.set('Download verified (zstd delta / signature OK).')
      pushToast({ title: 'Update ready to install', tone: 'success' })
    } catch (err) {
      errorText.set(err instanceof Error ? err.message : String(err))
    } finally {
      downloading.set(false)
      abortController = null
    }
  }

  return (
    <View testID="nsh-updater-card" class="gap-2.5 pt-2 border-t border-border">
      <View class="flex-row items-center justify-between gap-2">
        <Badge label={runtimeLabel} variant="outline" />
        <Button
          testID="updater-check-btn"
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Check for Updates"
          loading={checking()}
          onPress={() => void handleCheck()}
        />
      </View>

      <Text class="text-xs text-muted-foreground">{statusText()}</Text>

      <If when={progressText()}>{(msg) => <Text class="text-xs text-foreground">{msg()}</Text>}</If>

      <If when={errorText()}>{(msg) => <InlineError message={msg()} />}</If>

      <If when={available()}>
        {(upd) => (
          <View class="rounded-lg border border-border bg-background p-3 gap-2">
            <View class="flex-row items-center justify-between">
              <Text class="text-xs font-semibold text-foreground">Version {upd().version}</Text>
              <Badge label={upd().canInstall ? 'Delta Ready' : 'Manual'} variant="info" />
            </View>
            <If when={upd().notes}>
              {(notes) => <Text class="text-xs text-muted-foreground">{notes()}</Text>}
            </If>
            <View class="flex-row items-center gap-2">
              <If when={!downloaded() && !downloading() && upd().canInstall}>
                <Button
                  variant="primary"
                  size="sm"
                  icon="download"
                  label="Download Update"
                  onPress={() => void handleDownload()}
                />
              </If>
              <If when={downloading()}>
                <Button
                  variant="destructive"
                  size="sm"
                  label="Cancel"
                  onPress={() => abortController?.abort()}
                />
              </If>
              <If when={downloaded()}>
                <Button
                  variant="primary"
                  size="sm"
                  label="Install & Restart"
                  onPress={() => void installAndRestart()}
                />
                <Button
                  variant="outline"
                  size="sm"
                  label="Install on Quit"
                  onPress={() => void installOnQuit()}
                />
              </If>
            </View>
          </View>
        )}
      </If>
    </View>
  )
}
