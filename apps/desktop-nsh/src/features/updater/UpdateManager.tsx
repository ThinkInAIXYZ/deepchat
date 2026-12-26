import { openUrl, signal, Text, View } from 'nsh'
import {
  checkForUpdate,
  downloadUpdate,
  installAndRestart,
  installOnQuit,
  shellInfo,
  type AppUpdate
} from 'nsh/updater'
import { coreStatus, createUpgradeClient } from '../../api'
import { currentLocale } from '../../stores/app'
import { Badge, Button, InlineError, pushToast, tr } from '../../ui'

const GITHUB_RELEASES_URL = 'https://github.com/ThinkInAIXYZ/deepchat/releases'

export interface UpdateManagerProps {
  channel?: 'stable' | 'beta'
}

export function UpdateManager(props: UpdateManagerProps = {}) {
  const checking = signal(false)
  const downloading = signal(false)
  const downloaded = signal(false)
  const progressText = signal<string | null>(null)
  const available = signal<AppUpdate | null>(null)
  const statusText = signal<string | null>(null)
  const errorText = signal<string | null>(null)
  let abortController: AbortController | null = null

  let runtimeLabel = 'NSH'
  let nativeUpdaterConfigured = false
  try {
    const info = shellInfo()
    runtimeLabel = `NSH ${info.nshVersion}${info.version ? ` · ${info.version}` : ''}`
    nativeUpdaterConfigured = Boolean(info.version)
  } catch {
    runtimeLabel = 'NSH Runtime'
  }

  const handleCheck = async () => {
    checking.set(true)
    errorText.set(null)
    statusText.set(null)
    available.set(null)
    const activeChannel = props.channel ?? 'beta'
    const locale = currentLocale() === 'system' ? undefined : currentLocale()

    try {
      if (nativeUpdaterConfigured) {
        // Default feed in `nsh.json` (`updater.github`) serves stable releases.
        // Try named `beta` channel if declared in `nsh.json`, falling back cleanly to default feed.
        let result: AppUpdate | null
        if (activeChannel === 'beta') {
          try {
            result = await checkForUpdate({ channel: 'beta', locale })
          } catch {
            result = await checkForUpdate({ locale })
          }
        } else {
          result = await checkForUpdate({ locale })
        }
        available.set(result)
        statusText.set(
          result
            ? tr('update.versionAvailable', { version: result.version })
            : tr('update.alreadyUpToDate')
        )
        return
      }

      if (coreStatus().state === 'ready') {
        const upgradeClient = createUpgradeClient()
        await upgradeClient.checkUpdate('manual')
        const snapshot = await upgradeClient.getUpdateStatus()
        if (snapshot.status === 'available' && snapshot.updateInfo) {
          const info = snapshot.updateInfo
          available.set({
            version: info.version,
            notes: info.releaseNotes || null,
            url: info.githubUrl || info.downloadUrl || GITHUB_RELEASES_URL,
            canInstall: false,
            shell: false
          })
          statusText.set(tr('update.versionAvailable', { version: info.version }))
        } else if (snapshot.status === 'not-available') {
          statusText.set(tr('update.alreadyUpToDate'))
        } else if (snapshot.status === 'error') {
          errorText.set(snapshot.error || 'Update check failed.')
        } else {
          statusText.set(
            `Automatic update feed is not configured in this build (${activeChannel}). Check GitHub Releases for manual downloads.`
          )
        }
        return
      }

      errorText.set(
        `Update feed is not configured for this build (${activeChannel}) and Core runtime is unavailable.`
      )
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

      <If when={statusText()}>
        {(msg) => <Text class="text-xs text-muted-foreground">{msg()}</Text>}
      </If>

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
              <If when={!upd().canInstall}>
                <Button
                  testID="updater-manual-download-btn"
                  variant="primary"
                  size="sm"
                  icon="external-link"
                  label={tr('update.githubDownload')}
                  onPress={() => void openUrl(upd().url || GITHUB_RELEASES_URL)}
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
