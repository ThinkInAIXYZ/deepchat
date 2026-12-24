import { defineComponent, inject, provide } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import type {
  AgentCommandShellConfig,
  GitBashAvailability,
  WslAvailability
} from '@shared/commandShell'

const SELECT_UPDATE_KEY = Symbol('command-shell-select-update')

const passthrough = (name: string) => defineComponent({ name, template: '<div><slot /></div>' })

function createDeferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise
  })
  return { promise, resolve }
}

async function setup(options: {
  platform?: NodeJS.Platform
  config?: AgentCommandShellConfig
  availability?: GitBashAvailability
  wsl?: WslAvailability
  availabilityPromise?: Promise<GitBashAvailability>
  updatePromise?: Promise<AgentCommandShellConfig>
  selectedFile?: string
  updateError?: Error
  checkError?: Error
}) {
  vi.resetModules()
  const savedConfig = options.config ?? { preference: 'auto' }
  let commandShellChangedListener:
    | ((payload: { config: AgentCommandShellConfig; version: number }) => void)
    | undefined
  const stopCommandShellChanged = vi.fn()
  const settingsClient = {
    getCommandShell: vi.fn().mockResolvedValue(savedConfig),
    updateCommandShell: options.updateError
      ? vi.fn().mockRejectedValue(options.updateError)
      : options.updatePromise
        ? vi.fn().mockReturnValue(options.updatePromise)
        : vi.fn(async (config: AgentCommandShellConfig) => config),
    checkCommandShell: options.checkError
      ? vi.fn().mockRejectedValue(options.checkError)
      : options.availabilityPromise
        ? vi.fn().mockReturnValue(options.availabilityPromise.then((gitBash) => ({ gitBash })))
        : vi.fn().mockResolvedValue({
            wsl: options.wsl,
            gitBash: options.availability ?? {
              supported: true,
              available: false,
              error: 'not-found'
            }
          }),
    onCommandShellChanged: vi.fn(
      (listener: (payload: { config: AgentCommandShellConfig; version: number }) => void) => {
        commandShellChangedListener = listener
        return stopCommandShellChanged
      }
    )
  }
  const deviceClient = {
    getDeviceInfo: vi.fn().mockResolvedValue({
      platform: options.platform ?? 'win32',
      osVersion: '',
      osVersionMetadata: []
    }),
    selectFiles: vi
      .fn()
      .mockResolvedValue(
        options.selectedFile
          ? { canceled: false, filePaths: [options.selectedFile] }
          : { canceled: true, filePaths: [] }
      )
  }

  vi.doMock('@api/SettingsClient', () => ({ createSettingsClient: () => settingsClient }))
  vi.doMock('@api/DeviceClient', () => ({ createDeviceClient: () => deviceClient }))
  vi.doMock('@/stores/language', () => ({ useLanguageStore: () => ({ dir: 'ltr' }) }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}:${JSON.stringify(params)}` : key
    })
  }))

  const CommandShellSettingsSection = (
    await import('../../../src/renderer/settings/components/common/CommandShellSettingsSection.vue')
  ).default
  const wrapper = mount(CommandShellSettingsSection, {
    global: {
      stubs: {
        Icon: true,
        Select: defineComponent({
          name: 'Select',
          props: ['modelValue', 'disabled'],
          emits: ['update:modelValue'],
          setup(_props, { emit }) {
            provide(SELECT_UPDATE_KEY, (value: string) => emit('update:modelValue', value))
          },
          template: '<div><slot /></div>'
        }),
        SelectContent: defineComponent({
          name: 'SelectContent',
          template: '<div data-slot="select-content"><slot /></div>'
        }),
        SelectItem: defineComponent({
          name: 'SelectItem',
          props: ['value'],
          setup() {
            return { selectValue: inject<(value: string) => void>(SELECT_UPDATE_KEY) }
          },
          template:
            '<button type="button" :data-value="value" @click="selectValue?.(value)" @keydown.enter="selectValue?.(value)"><slot /></button>'
        }),
        SelectTrigger: defineComponent({
          name: 'SelectTrigger',
          template: '<button type="button" data-slot="select-trigger"><slot /></button>'
        }),
        SelectValue: passthrough('SelectValue'),
        Input: defineComponent({
          name: 'Input',
          inheritAttrs: false,
          props: ['modelValue', 'disabled'],
          emits: ['update:modelValue'],
          template:
            '<input v-bind="$attrs" :value="modelValue" :disabled="disabled" @input="$emit(\'update:modelValue\', $event.target.value)" />'
        }),
        DcButton: defineComponent({
          name: 'DcButton',
          inheritAttrs: false,
          props: ['disabled'],
          template: '<button v-bind="$attrs" :disabled="disabled"><slot /></button>'
        })
      }
    }
  })
  await flushPromises()

  return {
    wrapper,
    settingsClient,
    deviceClient,
    stopCommandShellChanged,
    emitCommandShellChanged(config: AgentCommandShellConfig) {
      commandShellChangedListener?.({ config, version: Date.now() })
    }
  }
}

describe('CommandShellSettingsSection', () => {
  it('offers WSL only on Windows and checks the distribution after selecting it', async () => {
    const { wrapper, settingsClient } = await setup({
      wsl: { supported: true, available: true, distribution: 'Ubuntu' }
    })
    expect(settingsClient.checkCommandShell).not.toHaveBeenCalled()
    expect(settingsClient.updateCommandShell).not.toHaveBeenCalled()
    await wrapper.get('[data-value="wsl"]').trigger('click')
    await flushPromises()
    expect(settingsClient.updateCommandShell).toHaveBeenCalledWith({ preference: 'wsl' })
    expect(wrapper.text()).toContain('settings.common.commandShell.wslScope')
    expect(wrapper.get('[data-testid="command-shell-status"]').text()).toContain('Ubuntu')
    await wrapper.get('[data-testid="command-shell-refresh"]').trigger('click')
    expect(settingsClient.checkCommandShell).toHaveBeenLastCalledWith(true)
    wrapper.unmount()
    for (const platform of ['linux', 'darwin'] as const) {
      const other = await setup({ platform })
      expect(other.wrapper.find('[data-value="wsl"]').exists()).toBe(false)
      expect(other.settingsClient.checkCommandShell).not.toHaveBeenCalled()
      other.wrapper.unmount()
    }
  })

  it('shows WSL availability on load and after an external settings change', async () => {
    const { wrapper, settingsClient, emitCommandShellChanged } = await setup({
      config: { preference: 'wsl' },
      wsl: { supported: true, available: false, error: 'unavailable' }
    })
    expect(wrapper.text()).toContain('settings.common.commandShell.wslUnavailable')
    emitCommandShellChanged({ preference: 'cmd' })
    await flushPromises()
    expect(wrapper.find('[data-testid="command-shell-status"]').exists()).toBe(false)
    settingsClient.checkCommandShell.mockResolvedValue({
      wsl: { supported: true, available: true, distribution: 'Debian' }
    })
    emitCommandShellChanged({ preference: 'wsl' })
    await flushPromises()
    expect(wrapper.text()).toContain('Debian')
    expect(settingsClient.updateCommandShell).not.toHaveBeenCalled()
  })

  it('distinguishes a failed WSL check from a confirmed unavailable distribution', async () => {
    const { wrapper, settingsClient } = await setup({
      config: { preference: 'wsl' },
      checkError: new Error('Could not reach the host')
    })
    const status = wrapper.get('[data-testid="command-shell-status"]')
    expect(status.text()).toBe('settings.common.commandShell.wslCheckFailed')
    settingsClient.checkCommandShell.mockResolvedValue({
      wsl: { supported: true, available: false, error: 'unavailable' }
    })
    await wrapper.get('[data-testid="command-shell-refresh"]').trigger('click')
    await flushPromises()
    expect(status.text()).toBe('settings.common.commandShell.wslUnavailable')
  })

  it('keeps the Windows shell and shows the reason when dim rejects WSL', async () => {
    const { wrapper } = await setup({
      config: { preference: 'cmd' },
      updateError: new Error('No default WSL distribution')
    })
    await wrapper.get('[data-value="wsl"]').trigger('click')
    await flushPromises()
    expect(wrapper.findComponent({ name: 'Select' }).props('modelValue')).toBe('cmd')
    expect(wrapper.text()).toContain('No default WSL distribution')
    expect(wrapper.text()).toContain('settings.common.commandShell.wslUnavailable')
  })

  it('shows the WSL reason once when dim already suggests a fix', async () => {
    const reason =
      'The default WSL distribution is unavailable or has no bash. Install one with `wsl --install`, or choose a Windows shell.'
    const { wrapper } = await setup({
      config: { preference: 'cmd' },
      updateError: new Error(reason)
    })
    await wrapper.get('[data-value="wsl"]').trigger('click')
    await flushPromises()
    expect(wrapper.findComponent({ name: 'Select' }).props('modelValue')).toBe('cmd')
    expect(wrapper.text()).toContain(reason)
    expect(wrapper.text()).not.toContain('settings.common.commandShell.wslUnavailable')
  })

  it('keeps an unavailable explicit Git Bash selection instead of falling back', async () => {
    const { wrapper, settingsClient } = await setup({ config: { preference: 'auto' } })

    await wrapper.get('[data-value="git-bash"]').trigger('click')
    await flushPromises()

    expect(settingsClient.updateCommandShell).toHaveBeenCalledWith({ preference: 'git-bash' })
    expect(settingsClient.checkCommandShell).toHaveBeenCalledWith(false)
    expect(wrapper.get('[data-testid="command-shell-preference"]').exists()).toBe(true)
    expect(wrapper.get('[data-testid="command-shell-status"]').text()).toContain(
      'settings.common.commandShell.errors.not-found'
    )
    expect(wrapper.text()).not.toContain('settings.common.commandShell.wslScope')
  })

  it('keeps the persisted profile when a preference update fails', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {})
    try {
      const { wrapper, settingsClient } = await setup({
        config: { preference: 'auto' },
        updateError: new Error('write failed')
      })

      await wrapper.get('[data-value="git-bash"]').trigger('click')
      await flushPromises()

      expect(settingsClient.updateCommandShell).toHaveBeenCalledWith({ preference: 'git-bash' })
      expect(settingsClient.checkCommandShell).not.toHaveBeenCalled()
      expect(wrapper.find('[data-testid="command-shell-status"]').exists()).toBe(false)
      expect(wrapper.text()).toContain('settings.common.commandShell.updateFailed')
      expect(wrapper.text()).toContain('write failed')
    } finally {
      consoleError.mockRestore()
    }
  })

  it('lets the user browse for Git Bash after the first selection fails', async () => {
    const executable = 'D:\\Portable Git\\bin\\bash.exe'
    const { wrapper, settingsClient } = await setup({ selectedFile: executable })
    settingsClient.updateCommandShell.mockRejectedValueOnce(new Error('Git Bash is unavailable'))
    await wrapper.get('[data-value="git-bash"]').trigger('click')
    await flushPromises()
    const select = wrapper.findComponent({ name: 'Select' })
    expect(select.props('modelValue')).toBe('auto')
    expect(wrapper.find('[data-testid="command-shell-executable"]').exists()).toBe(true)
    await wrapper.get('[data-testid="command-shell-browse"]').trigger('click')
    await flushPromises()
    expect(settingsClient.updateCommandShell).toHaveBeenLastCalledWith({
      preference: 'git-bash',
      gitBashExecutableOverride: executable
    })
    expect(select.props('modelValue')).toBe('git-bash')
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
  })

  it('rechecks a saved Git Bash path without forcing a WSL probe', async () => {
    const executable = 'D:\\Portable Git\\bin\\bash.exe'
    const { wrapper, settingsClient, deviceClient } = await setup({
      config: { preference: 'git-bash' },
      selectedFile: executable
    })

    await wrapper.get('[data-testid="command-shell-browse"]').trigger('click')
    await flushPromises()

    expect(deviceClient.selectFiles).toHaveBeenCalledWith({
      filters: [{ name: 'Git Bash', extensions: ['exe'] }],
      multiple: false
    })
    expect(settingsClient.updateCommandShell).toHaveBeenCalledWith({
      preference: 'git-bash',
      gitBashExecutableOverride: executable
    })
    expect(settingsClient.checkCommandShell).toHaveBeenLastCalledWith(false)
  })

  it('lets the user clear a missing Git Bash override after a failed switch from WSL', async () => {
    const { wrapper, settingsClient } = await setup({
      config: { preference: 'wsl', gitBashExecutableOverride: 'D:\\Missing\\bash.exe' },
      wsl: { supported: true, available: true, distribution: 'Ubuntu' }
    })
    settingsClient.updateCommandShell.mockRejectedValueOnce(new Error('Git Bash is unavailable'))
    await wrapper.get('[data-value="git-bash"]').trigger('click')
    await flushPromises()
    expect(wrapper.findComponent({ name: 'Select' }).props('modelValue')).toBe('wsl')
    expect(wrapper.text()).toContain('Git Bash is unavailable')
    await wrapper.get('[data-testid="command-shell-clear"]').trigger('click')
    await flushPromises()
    expect(settingsClient.updateCommandShell).toHaveBeenLastCalledWith({ preference: 'git-bash' })
    expect(wrapper.findComponent({ name: 'Select' }).props('modelValue')).toBe('git-bash')
  })

  it('persists an edited executable atomically with a preference change', async () => {
    const existingExecutable = 'C:\\Program Files\\Git\\bin\\bash.exe'
    const editedExecutable = 'D:\\Portable Git\\bin\\bash.exe'
    const { wrapper, settingsClient } = await setup({
      config: {
        preference: 'git-bash',
        gitBashExecutableOverride: existingExecutable
      }
    })
    await wrapper.get('[data-testid="command-shell-executable"]').setValue(editedExecutable)

    const item = wrapper.get('[data-value="windows-powershell"]')
    item.element.dispatchEvent(new Event('pointerdown', { bubbles: true, cancelable: true }))
    wrapper
      .get('[data-testid="command-shell-executable"]')
      .element.dispatchEvent(new FocusEvent('blur'))
    item.element.dispatchEvent(new Event('pointerup', { bubbles: true, cancelable: true }))
    item.element.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
    await flushPromises()

    expect(settingsClient.updateCommandShell).toHaveBeenCalledOnce()
    expect(settingsClient.updateCommandShell).toHaveBeenCalledWith({
      preference: 'windows-powershell',
      gitBashExecutableOverride: editedExecutable
    })
  })

  it('does not save the executable on Enter while an IME composition is active', async () => {
    const { wrapper, settingsClient } = await setup({ config: { preference: 'git-bash' } })
    const input = wrapper.get('[data-testid="command-shell-executable"]')
    await input.setValue('D:\\工具\\bash.exe')

    await input.trigger('keydown', { key: 'Enter', isComposing: true })
    await input.trigger('keydown', { key: 'Enter', keyCode: 229 })
    expect(settingsClient.updateCommandShell).not.toHaveBeenCalled()

    await input.trigger('keydown', { key: 'Enter' })
    await flushPromises()
    expect(settingsClient.updateCommandShell).toHaveBeenCalledExactlyOnceWith({
      preference: 'git-bash',
      gitBashExecutableOverride: 'D:\\工具\\bash.exe'
    })
  })

  it('discards an availability result for a configuration replaced by an event', async () => {
    const availability = createDeferred<GitBashAvailability>()
    const { wrapper, settingsClient, emitCommandShellChanged } = await setup({
      config: { preference: 'git-bash' },
      availabilityPromise: availability.promise
    })

    emitCommandShellChanged({ preference: 'windows-powershell' })
    settingsClient.checkCommandShell.mockResolvedValue({
      gitBash: { supported: true, available: false, error: 'not-found' },
      wsl: { supported: true, available: true, distribution: 'Debian' }
    })
    availability.resolve({
      supported: true,
      available: true,
      executable: 'C:\\Stale\\bash.exe',
      source: 'override'
    })
    await flushPromises()

    emitCommandShellChanged({ preference: 'git-bash' })
    await flushPromises()

    expect(wrapper.get('[data-testid="command-shell-status"]').text()).toContain(
      'settings.common.commandShell.errors.not-found'
    )
    expect(wrapper.get('[data-testid="command-shell-status"]').text()).not.toContain(
      'C:\\Stale\\bash.exe'
    )
    emitCommandShellChanged({ preference: 'wsl' })
    await flushPromises()
    expect(wrapper.get('[data-testid="command-shell-status"]').text()).toContain('Debian')
  })
})
