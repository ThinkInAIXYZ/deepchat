import { Image, signal, Text, View } from 'nsh'
import { Window } from 'nsh/desktop'
import { Badge, Button } from '../../ui'

export const agentPipVisible = signal(false)
export const agentPipTitle = signal('Agent Preview')
export const agentPipFrameSrc = signal<string | null>(null)
export const agentPipStatus = signal<'running' | 'paused'>('running')

export function showAgentPreviewPip(title: string, frameSrc?: string | null): void {
  agentPipTitle.set(title)
  if (frameSrc !== undefined) agentPipFrameSrc.set(frameSrc)
  agentPipVisible.set(true)
}

export function hideAgentPreviewPip(): void {
  agentPipVisible.set(false)
}

export function AgentPreviewPip() {
  return (
    <Window
      id="agent-pip"
      title={agentPipTitle()}
      kind="panel"
      level="floating"
      activate={false}
      open={agentPipVisible()}
      defaultSize={{ width: 340, height: 240 }}
      onOpenChange={(ev) => agentPipVisible.set(ev.open)}
    >
      <View testID="agent-preview-pip" class="flex-1 bg-card p-3 justify-between gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-semibold text-foreground truncate">{agentPipTitle()}</Text>
          <Badge
            label={agentPipStatus() === 'running' ? 'Live' : 'Paused'}
            variant={agentPipStatus() === 'running' ? 'info' : 'warning'}
          />
        </View>

        <View class="flex-1 rounded-lg border border-border bg-background items-center justify-center overflow-hidden">
          <If when={agentPipFrameSrc()}>
            {(src) => <Image src={src()} style={{ width: 300, height: 150 }} />}
          </If>
          <If when={!agentPipFrameSrc()}>
            <Text class="text-xs text-muted-foreground">Waiting for preview frame...</Text>
          </If>
        </View>

        <View class="flex-row justify-end gap-1.5">
          <Button
            variant="outline"
            size="sm"
            label={agentPipStatus() === 'running' ? 'Pause' : 'Resume'}
            onPress={() => agentPipStatus.update((s) => (s === 'running' ? 'paused' : 'running'))}
          />
          <Button variant="destructive" size="sm" label="Close" onPress={hideAgentPreviewPip} />
        </View>
      </View>
    </Window>
  )
}
