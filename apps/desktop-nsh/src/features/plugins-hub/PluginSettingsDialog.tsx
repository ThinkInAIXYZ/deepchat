import { Text, View } from 'nsh'
import { Button, Dialog, Input } from '../../ui'

export interface PluginSettingsDialogProps {
  open: boolean
  pluginId: string | null
  pluginName: string
  onClose: () => void
}

/**
 * Controlled dialog replacing Electron's `pluginSettingsWindow.ts`.
 * Plugins can never open unowned native windows; all configuration stays inside this host-owned surface.
 */
export function PluginSettingsDialog(props: PluginSettingsDialogProps) {
  return (
    <Dialog
      open={props.open}
      title={`Plugin Settings · ${props.pluginName}`}
      description="Host-controlled settings surface (plugins cannot open standalone windows)."
      width={560}
      onClose={props.onClose}
      footer={<Button variant="primary" label="Done" onPress={props.onClose} />}
    >
      <View class="gap-3">
        <Text class="text-xs text-muted-foreground">Plugin ID: {props.pluginId ?? 'none'}</Text>
        <Input
          label="Custom Environment Note"
          value=""
          placeholder="Configure via Headless Core plugin manifest"
          readonly
        />
      </View>
    </Dialog>
  )
}
