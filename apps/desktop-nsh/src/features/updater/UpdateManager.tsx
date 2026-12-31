import { openUrl, signal, Text, View } from 'nsh'
import {
  checkForUpdate,
  downloadUpdate,
  installAndRestart,
  installOnQuit,
  shellInfo,
  type AppUpdate
} from 'nsh/updater'
import {
  coreStatus,
  createConfigClient,
  createDeviceClient,
  createUpgradeClient,
  offlinePreviewMode
} from '../../api'
import { currentLocale, openSettingsSection } from '../../stores/app'
import { Badge, Button, InlineError, pushToast, tr } from '../../ui'

const GITHUB_RELEASES_URL = 'https://github.com/ThinkInAIXYZ/deepchat/releases'
const STARTUP_CHECK_DELAY_MS = 4000

export type UpdateChannel = 'stable' | 'beta'

export function resolveDefaultUpdateChannel(version: string | null | undefined): UpdateChannel {
  const coreAndPre = (version ?? '').trim().split('+')[0] ?? ''
  const dashIdx = coreAndPre.indexOf('-')
  return dashIdx !== -1 && coreAndPre.slice(dashIdx + 1).trim().length > 0 ? 'beta' : 'stable'
}

export async function resolveEffectiveUpdateChannel(
  fallbackVersion?: string
): Promise<UpdateChannel> {
  if (coreStatus().state === 'ready') {
    try {
      const resolved = await createConfigClient().getUpdateChannel()
      if (resolved === 'stable' || resolved === 'beta') {
        return resolved
      }
    } catch {
      // fall through to host app version
    }
    try {
      const appVersion = await createDeviceClient().getAppVersion()
      if (appVersion && appVersion.trim()) {
        return resolveDefaultUpdateChannel(appVersion)
      }
    } catch {
      // fall through to shellInfo/fallbackVersion
    }
  }
  const info = readNativeUpdaterInfo()
  return resolveDefaultUpdateChannel(fallbackVersion || info.version)
}

export interface UpdateManagerProps {
  channel?: UpdateChannel | (() => UpdateChannel)
}

// Shared module-level updater state so a background startup check and the Settings -> About card stay in sync.
const checking = signal(false)
const downloading = signal(false)
const downloaded = signal(false)
const progressText = signal<string | null>(null)
const available = signal<AppUpdate | null>(null)
const statusText = signal<string | null>(null)
const errorText = signal<string | null>(null)
let abortController: AbortController | null = null
let startupCheckScheduled = false

function readNativeUpdaterInfo(): { runtimeLabel: string; configured: boolean; version: string } {
  try {
    const info = shellInfo()
    return {
      runtimeLabel: `NSH ${info.nshVersion}${info.version ? ` · ${info.version}` : ''}`,
      configured: Boolean(info.version),
      version: info.version ?? ''
    }
  } catch {
    return {
      runtimeLabel: 'NSH Runtime',
      configured: false,
      version: ''
    }
  }
}

async function queryNativeFeed(
  channel: UpdateChannel,
  locale: string | undefined
): Promise<AppUpdate | null> {
  // Default feed in `nsh.json` (`updater.github`) serves stable releases.
  // Beta channel queries the signed `nsh-beta` rolling feed, falling back cleanly to default feed.
  if (channel === 'beta') {
    try {
      return await checkForUpdate({ channel: 'beta', locale })
    } catch {
      return await checkForUpdate({ locale })
    }
  }
  return await checkForUpdate({ locale })
}

export async function runUpdateCheck(options: {
  channel: UpdateChannel
  silent?: boolean
}): Promise<AppUpdate | null> {
  if (checking()) return available()
  const { configured } = readNativeUpdaterInfo()
  const silent = Boolean(options.silent)
  const activeChannel = options.channel
  const locale = currentLocale() === 'system' ? undefined : currentLocale()

  if (silent && (offlinePreviewMode() || !configured)) {
    return null
  }

  checking.set(true)
  if (!silent) {
    errorText.set(null)
    statusText.set(null)
    available.set(null)
  }

  try {
    if (configured) {
      const result = await queryNativeFeed(activeChannel, locale)
      if (result) {
        available.set(result)
        statusText.set(tr('update.versionAvailable', { version: result.version }))
        if (silent) {
          pushToast({
            title: tr('update.newVersion'),
            description: tr('update.versionAvailable', { version: result.version }),
            tone: 'info',
            durationMs: 8000,
            action: {
              label: tr('update.updateNow'),
              onPress: () => openSettingsSection('about')
            }
          })
        }
      } else if (!silent) {
        available.set(null)
        statusText.set(tr('update.alreadyUpToDate'))
      }
      return result
    }

    if (coreStatus().state === 'ready') {
      const upgradeClient = createUpgradeClient()
      await upgradeClient.checkUpdate('manual')
      const snapshot = await upgradeClient.getUpdateStatus()
      if (snapshot.status === 'available' && snapshot.updateInfo) {
        const info = snapshot.updateInfo
        const mapped: AppUpdate = {
          version: info.version,
          notes: info.releaseNotes || null,
          url: info.githubUrl || info.downloadUrl || GITHUB_RELEASES_URL,
          canInstall: false,
          shell: false
        }
        available.set(mapped)
        statusText.set(tr('update.versionAvailable', { version: info.version }))
        return mapped
      }
      if (snapshot.status === 'not-available') {
        statusText.set(tr('update.alreadyUpToDate'))
      } else if (snapshot.status === 'error') {
        errorText.set(snapshot.error || 'Update check failed.')
      } else {
        statusText.set(
          `Automatic update feed is not configured in this build (${activeChannel}). Check GitHub Releases for manual downloads.`
        )
      }
      return null
    }

    if (!silent) {
      errorText.set(
        `Update feed is not configured for this build (${activeChannel}) and Core runtime is unavailable.`
      )
    }
    return null
  } catch (err) {
    if (!silent) {
      errorText.set(err instanceof Error ? err.message : String(err))
    }
    return null
  } finally {
    checking.set(false)
  }
}

export function scheduleStartupUpdateCheck(): void {
  if (startupCheckScheduled || offlinePreviewMode()) return
  const { configured, version } = readNativeUpdaterInfo()
  if (!configured) return
  startupCheckScheduled = true

  setTimeout(() => {
    void (async () => {
      const channel = await resolveEffectiveUpdateChannel(version)
      await runUpdateCheck({ channel, silent: true })
    })()
  }, STARTUP_CHECK_DELAY_MS)
}

export function UpdateManager(props: UpdateManagerProps = {}) {
  const { runtimeLabel, version } = readNativeUpdaterInfo()

  const resolveChannel = async (): Promise<UpdateChannel> => {
    const raw = typeof props.channel === 'function' ? props.channel() : props.channel
    if (raw === 'stable' || raw === 'beta') return raw
    return await resolveEffectiveUpdateChannel(version)
  }

  const handleCheck = async () => {
    await runUpdateCheck({ channel: await resolveChannel(), silent: false })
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
