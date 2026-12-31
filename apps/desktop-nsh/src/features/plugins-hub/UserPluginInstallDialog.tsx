import { cleanup, effect, Scroll, signal, Text, View } from 'nsh'
import type { PreparedUserPlugin, UserPluginSource } from '@shared/types/userPlugin'
import { coreStatus, createDeviceClient, createPluginClient, showNativeOpenDialog } from '../../api'
import { Badge, Button, Checkbox, Dialog, InlineError, Input, pushToast, Tabs, tr } from '../../ui'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i

function createUuidV4(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID()
  }
  const bytes = new Uint8Array(16)
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes)
  } else {
    for (let i = 0; i < 16; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256)
    }
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40
  bytes[8] = (bytes[8] & 0x3f) | 0x80
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

export interface UserPluginInstallDialogProps {
  open: boolean
  onClose: () => void
  onInstalled: () => void
}

export function UserPluginInstallDialog(props: UserPluginInstallDialogProps) {
  const sourceKind = signal<'git' | 'zip' | 'directory'>('git')
  const gitUrl = signal('')
  const gitRef = signal('')
  const localPath = signal('')
  const subdirectory = signal('')

  const prepared = signal<PreparedUserPlugin | null>(null)
  const selectSkills = signal(true)
  const selectHooks = signal(false)
  const selectMcp = signal(false)

  const inspecting = signal(false)
  const installing = signal(false)
  const errorMessage = signal<string | null>(null)

  let generation = 0
  let inFlightRequestId: string | null = null

  const discardPrepared = () => {
    generation += 1
    const opId = prepared()?.operationId ?? inFlightRequestId
    prepared.set(null)
    inFlightRequestId = null
    if (opId && UUID_RE.test(opId) && coreStatus().state === 'ready') {
      void createPluginClient()
        .discardPrepared(opId)
        .catch(() => {})
    }
  }

  cleanup(() => {
    discardPrepared()
  })

  effect(() => {
    const isOpen = props.open
    queueMicrotask(() => {
      if (!isOpen) {
        discardPrepared()
        errorMessage.set(null)
        inspecting.set(false)
        installing.set(false)
        return
      }
      errorMessage.set(null)
      selectSkills.set(true)
      selectHooks.set(false)
      selectMcp.set(false)
    })
  })

  const hasSelectedCapability = () => {
    const prep = prepared()
    if (!prep) return false
    return Boolean(
      (selectSkills() && prep.package.skills.length > 0) ||
        (selectHooks() && prep.package.hooks.length > 0) ||
        (selectMcp() && prep.package.mcpServers.length > 0)
    )
  }

  const canInspect = () => {
    if (inspecting() || installing()) return false
    return sourceKind() === 'git' ? gitUrl().trim().length > 0 : localPath().trim().length > 0
  }

  const browseLocalSource = async () => {
    if (inspecting() || installing()) return
    errorMessage.set(null)
    try {
      const isDir = sourceKind() === 'directory'
      let picked = ''
      if (coreStatus().state === 'ready') {
        const device = createDeviceClient()
        const res = isDir
          ? await device.selectDirectory()
          : await device.selectFiles({ filters: [{ name: 'ZIP', extensions: ['zip'] }] })
        if (!res.canceled && res.filePaths[0]) picked = res.filePaths[0]
      } else {
        const res = await showNativeOpenDialog({
          properties: [isDir ? 'openDirectory' : 'openFile'],
          ...(isDir ? {} : { filters: [{ name: 'ZIP', extensions: ['zip'] }] })
        })
        if (!res.canceled && res.filePaths[0]) picked = res.filePaths[0]
      }
      if (picked) {
        localPath.set(picked)
      }
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : String(err))
    }
  }

  const inspectPackage = async () => {
    if (!canInspect()) return
    if (coreStatus().state !== 'ready') {
      errorMessage.set(tr('settings.plugins.actionFailed'))
      return
    }
    inspecting.set(true)
    errorMessage.set(null)
    const version = ++generation
    const reqId = createUuidV4()
    inFlightRequestId = reqId

    try {
      const sub = subdirectory().trim()
      const common = sub ? { subdirectory: sub } : {}
      const source: UserPluginSource =
        sourceKind() === 'git'
          ? {
              kind: 'git',
              url: gitUrl().trim(),
              ...(gitRef().trim() ? { ref: gitRef().trim() } : {}),
              ...common
            }
          : {
              kind: sourceKind() as 'zip' | 'directory',
              path: localPath().trim(),
              ...common
            }

      const result = await createPluginClient().inspectSource(source, reqId)
      if (version !== generation || !props.open) {
        void createPluginClient()
          .discardPrepared(result.operationId)
          .catch(() => {})
        return
      }
      prepared.set(result)
      selectSkills.set(result.package.skills.length > 0)
      selectHooks.set(false)
      selectMcp.set(false)
    } catch (err) {
      if (version === generation) {
        errorMessage.set(err instanceof Error ? err.message : String(err))
      }
    } finally {
      if (version === generation) {
        inspecting.set(false)
        inFlightRequestId = null
      }
    }
  }

  const installPrepared = async () => {
    const prep = prepared()
    if (!prep || installing() || !hasSelectedCapability()) return
    if (coreStatus().state !== 'ready') {
      errorMessage.set(tr('settings.plugins.actionFailed'))
      return
    }
    installing.set(true)
    errorMessage.set(null)
    try {
      const result = await createPluginClient().installUserPlugin({
        operationId: prep.operationId,
        selection: {
          skills: selectSkills(),
          hooks: selectHooks(),
          mcp: selectMcp()
        }
      })
      if (!result.ok || !result.status) {
        throw new Error(result.error || tr('settings.plugins.actionFailed'))
      }
      prepared.set(null)
      gitUrl.set('')
      gitRef.set('')
      localPath.set('')
      subdirectory.set('')
      pushToast({
        title: `${tr('settings.userPlugins.install')}: ${result.status.name}`,
        tone: 'success',
        durationMs: 2500
      })
      props.onInstalled()
      props.onClose()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : String(err))
    } finally {
      installing.set(false)
    }
  }

  const handleClose = () => {
    if (installing()) return
    discardPrepared()
    props.onClose()
  }

  return (
    <Dialog
      open={props.open}
      title={tr('settings.userPlugins.install')}
      description={tr('settings.userPlugins.installDescription')}
      width={620}
      closeOnEscape={!installing()}
      closeOnBackdropPress={!installing()}
      onClose={handleClose}
      footer={
        <>
          <If when={Boolean(prepared())}>
            <Button
              variant="ghost"
              label={tr('common.back')}
              disabled={installing()}
              onPress={() => {
                discardPrepared()
                errorMessage.set(null)
              }}
            />
          </If>
          <Button
            variant="outline"
            label={tr('common.cancel')}
            disabled={installing()}
            onPress={handleClose}
          />
          <If when={!prepared()}>
            <Button
              testID="user-plugin-inspect-btn"
              variant="primary"
              label={tr('settings.userPlugins.inspect')}
              loading={inspecting()}
              disabled={!canInspect()}
              onPress={() => void inspectPackage()}
            />
          </If>
          <If when={Boolean(prepared())}>
            <Button
              testID="user-plugin-install-confirm-btn"
              variant="primary"
              label={tr('settings.userPlugins.install')}
              loading={installing()}
              disabled={installing() || !hasSelectedCapability()}
              onPress={() => void installPrepared()}
            />
          </If>
        </>
      }
    >
      <View class="gap-3">
        <If when={!prepared()}>
          <Tabs
            value={sourceKind()}
            onChange={(id) => {
              sourceKind.set(id as 'git' | 'zip' | 'directory')
              errorMessage.set(null)
            }}
            items={[
              { id: 'git', label: tr('settings.userPlugins.fromGit'), icon: 'git-branch' },
              { id: 'zip', label: tr('settings.userPlugins.fromZip'), icon: 'package' },
              {
                id: 'directory',
                label: tr('settings.userPlugins.chooseDirectory'),
                icon: 'folder-open'
              }
            ]}
          />

          <If when={sourceKind() === 'git'}>
            <Input
              testID="user-plugin-git-url-input"
              label={tr('settings.userPlugins.gitUrl')}
              value={gitUrl()}
              placeholder="https://github.com/owner/plugin.git"
              onChange={(v) => gitUrl.set(v)}
            />
            <Input
              label={tr('settings.userPlugins.gitRef')}
              value={gitRef()}
              placeholder="main"
              onChange={(v) => gitRef.set(v)}
            />
          </If>

          <If when={sourceKind() !== 'git'}>
            <View class="flex-row items-end gap-2">
              <Input
                testID="user-plugin-local-path-input"
                label={
                  sourceKind() === 'zip'
                    ? tr('settings.userPlugins.chooseZip')
                    : tr('settings.userPlugins.chooseDirectory')
                }
                value={localPath()}
                placeholder="/path/to/plugin.zip"
                class="flex-1"
                onChange={(v) => localPath.set(v)}
              />
              <Button
                variant="outline"
                size="md"
                icon="folder-open"
                label={tr('common.open')}
                disabled={inspecting()}
                onPress={() => void browseLocalSource()}
              />
            </View>
          </If>

          <Input
            label={tr('settings.userPlugins.subdirectory')}
            value={subdirectory()}
            onChange={(v) => subdirectory.set(v)}
          />
        </If>

        <If when={prepared()}>
          {(prep) => (
            <Scroll style={{ maxHeight: 360 }}>
              <View class="gap-3 pr-1">
                <View class="rounded-lg border border-border bg-muted/30 p-3 gap-1">
                  <View class="flex-row items-center gap-2">
                    <Text class="text-sm font-semibold text-foreground">{prep().package.name}</Text>
                    <Badge label={`v${prep().package.version}`} variant="outline" />
                  </View>
                  <If when={Boolean(prep().package.description)}>
                    <Text class="text-xs text-muted-foreground">{prep().package.description}</Text>
                  </If>
                  <Text class="text-xs font-mono text-muted-foreground">
                    {(() => {
                      const src = prep().source
                      return src.kind === 'git' ? src.url : src.path
                    })()}
                  </Text>
                  <Text class="text-xs font-mono text-muted-foreground">
                    SHA-256: {prep().digest}
                  </Text>
                </View>

                <Text class="text-xs text-muted-foreground">
                  {tr('settings.userPlugins.executionNotice')}
                </Text>

                <If when={prep().package.findings.length > 0}>
                  <View class="rounded-lg border border-warning/40 bg-warning/10 p-2.5 gap-1">
                    <Each of={prep().package.findings}>
                      {(finding) => <Text class="text-xs text-foreground">• {finding()}</Text>}
                    </Each>
                  </View>
                </If>

                <If when={prep().package.skills.length > 0}>
                  <View class="rounded-lg border border-border p-3 gap-1.5">
                    <Checkbox
                      checked={selectSkills()}
                      disabled={installing()}
                      label={`${tr('settings.userPlugins.useSkills')} (${prep().package.skills.length})`}
                      onChange={(v) => selectSkills.set(v)}
                    />
                    <Text class="text-xs text-muted-foreground pl-6">
                      {prep()
                        .package.skills.map((s) => s.name)
                        .join(', ')}
                    </Text>
                  </View>
                </If>

                <If when={prep().package.hooks.length > 0}>
                  <View class="rounded-lg border border-border p-3 gap-2">
                    <Checkbox
                      checked={selectHooks()}
                      disabled={installing()}
                      label={tr('settings.userPlugins.allowHooks')}
                      onChange={(v) => selectHooks.set(v)}
                    />
                    <Each of={prep().package.hooks}>
                      {(hook) => (
                        <View class="rounded bg-muted/60 p-2 gap-0.5">
                          <Text class="text-xs font-medium text-foreground">
                            {`${hook().event} ${hook().matcher ?? ''} · ${hook().timeout}s`}
                          </Text>
                          <Text class="text-xs font-mono text-muted-foreground">
                            {hook().command}
                          </Text>
                        </View>
                      )}
                    </Each>
                  </View>
                </If>

                <If when={prep().package.mcpServers.length > 0}>
                  <View class="rounded-lg border border-border p-3 gap-2">
                    <Checkbox
                      checked={selectMcp()}
                      disabled={installing()}
                      label={tr('settings.userPlugins.allowMcp')}
                      onChange={(v) => selectMcp.set(v)}
                    />
                    <Each of={prep().package.mcpServers}>
                      {(server) => (
                        <View class="rounded bg-muted/60 p-2 gap-1">
                          <Text class="text-xs font-medium text-foreground">
                            {`${server().name} · ${server().type}`}
                          </Text>
                          <Text class="text-xs font-mono text-muted-foreground">
                            {server().url ??
                              [server().command, ...(server().args ?? [])]
                                .filter(Boolean)
                                .join(' ')}
                          </Text>
                          <If when={server().requiredVariables.length > 0}>
                            <Text class="text-xs text-muted-foreground">
                              {`${tr('settings.userPlugins.requiredVariables')}: ${server().requiredVariables.join(', ')}`}
                            </Text>
                          </If>
                        </View>
                      )}
                    </Each>
                  </View>
                </If>
              </View>
            </Scroll>
          )}
        </If>

        <If when={errorMessage()}>{(err) => <InlineError message={err()} />}</If>
      </View>
    </Dialog>
  )
}
