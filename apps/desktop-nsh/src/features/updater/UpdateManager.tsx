import { signal, Text, View } from 'nsh'
import {
  checkForUpdate,
  downloadUpdate,
  installAndRestart,
  installOnQuit,
  shellInfo,
  type AppUpdate
} from 'nsh/updater'
import { Badge, Button, InlineError, pushToast, tr } from '../../ui'

export function UpdateManager() {
  const checking = signal(false)
  const downloading = signal(false)
  const downloaded = signal(false)
  const progressText = signal<string | null>(null)
  const available = signal<AppUpdate | null>(null)
  const statusText = signal<string | null>(null)
  const errorText = signal<string | null>(null)
  let abortController: AbortController | null = null

  let runtimeLabel = 'NSH'
  try {
    const info = shellInfo()
    runtimeLabel = `NSH ${info.nshVersion}${info.version ? ` · ${info.version}` : ''}`
  } catch {
    runtimeLabel = 'NSH Runtime'
  }

  const handleCheck = async () => {
    checking.set(true)
    errorText.set(null)
    try {
      const result = await checkForUpdate()
      available.set(result)
      if (result) {
        statusText.set(tr('update.versionAvailable', { version: result.version }))
      } else {
        statusText.set(tr('update.alreadyUpToDate'))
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
              ? `${tr('update.downloading')} ${pct}% (${Math.round(prog.received / 1024)} KB)`
              : `${tr('update.downloading')} (${Math.round(prog.received / 1024)} KB)`
          )
        },
        { signal: abortController.signal }
      )
      downloaded.set(true)
      progressText.set(tr('update.installUpdate'))
      pushToast({ title: tr('update.installUpdate'), tone: 'success' })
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
          label={checking() ? tr('settings.about.checking') : tr('about.checkUpdateButton')}
          loading={checking()}
          onPress={() => void handleCheck()}
        />
      </View>

      <Text class="text-xs text-muted-foreground">
        {statusText() ?? tr('settings.about.latestVersion')}
      </Text>

      <If when={progressText()}>{(msg) => <Text class="text-xs text-foreground">{msg()}</Text>}</If>

      <If when={errorText()}>{(msg) => <InlineError message={msg()} />}</If>

      <If when={available()}>
        {(upd) => (
          <View class="rounded-lg border border-border bg-background p-3 gap-2">
            <View class="flex-row items-center justify-between">
              <Text class="text-xs font-semibold text-foreground">
                {tr('update.version')} {upd().version}
              </Text>
              <Badge
                label={upd().canInstall ? tr('update.autoUpdate') : tr('update.githubDownload')}
                variant="info"
              />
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
                  label={tr('update.installUpdate')}
                  onPress={() => void handleDownload()}
                />
              </If>
              <If when={downloading()}>
                <Button
                  variant="destructive"
                  size="sm"
                  label={tr('common.cancel')}
                  onPress={() => abortController?.abort()}
                />
              </If>
              <If when={downloaded()}>
                <Button
                  variant="primary"
                  size="sm"
                  label={tr('update.installNow')}
                  onPress={() => void installAndRestart()}
                />
                <Button
                  variant="outline"
                  size="sm"
                  label={tr('update.later')}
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
