import { signal, Text, View } from 'nsh'
import { coreStatus, createMcpClient } from '../../../api'
import { Badge, Button, Dialog, Input, pushToast, Select, StatusPill, Switch } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface McpServerRow {
  name: string
  transport: 'stdio' | 'sse' | 'http' | 'inmemory'
  enabled: boolean
  running: boolean
  protocolEra?: string
  authState?: string
}

export function McpSettingsPage() {
  const mcpEnabled = signal(true)
  const servers = signal<McpServerRow[]>([
    {
      name: 'filesystem-local',
      transport: 'stdio',
      enabled: true,
      running: false,
      protocolEra: '2025-03-26',
      authState: 'none'
    }
  ])
  const addOpen = signal(false)
  const newName = signal('')
  const newTransport = signal<'stdio' | 'http' | 'sse'>('stdio')
  const newCommandOrUrl = signal('')
  const selectedDiagServer = signal<string | null>(null)
  const redactedDiagSummary = signal<string>('')
  const toolCount = signal(0)
  const resourceCount = signal(0)
  const promptCount = signal(0)

  const refreshMcp = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const client = createMcpClient()
      const [enabled, serverMap, clients, tools, resources, prompts] = await Promise.all([
        client.getMcpEnabled(),
        client.getMcpServers(),
        client.getMcpClients().catch(() => []),
        client.getAllToolDefinitions().catch(() => []),
        client.getAllResources().catch(() => []),
        client.getAllPrompts().catch(() => [])
      ])
      mcpEnabled.set(enabled)
      const runningNames = new Set(clients.filter((c) => c.isRunning).map((c) => c.name))
      servers.set(
        Object.entries(serverMap).map(([name, cfg]) => ({
          name,
          transport: (cfg.type === 'sse' || cfg.type === 'http' || cfg.type === 'inmemory'
            ? cfg.type
            : 'stdio') as McpServerRow['transport'],
          enabled: cfg.enabled !== false,
          running: runningNames.has(name)
        }))
      )
      toolCount.set(tools.length)
      resourceCount.set(resources.length)
      promptCount.set(prompts.length)
    } catch {
      // ignore
    }
  }

  if (coreStatus().state === 'ready') {
    void refreshMcp()
  }

  const handleToggleGlobal = async (enabled: boolean) => {
    mcpEnabled.set(enabled)
    if (coreStatus().state === 'ready') {
      await createMcpClient()
        .setMcpEnabled(enabled)
        .catch(() => {})
    }
  }

  const handleAddServer = async () => {
    const name = newName().trim()
    const target = newCommandOrUrl().trim()
    if (!name || !target) return
    const transport = newTransport()
    servers.update((list) => [
      ...list.filter((s) => s.name !== name),
      { name, transport, enabled: true, running: false }
    ])
    if (coreStatus().state === 'ready') {
      await createMcpClient()
        .addMcpServer(name, {
          type: transport,
          command: transport === 'stdio' ? target : '',
          args: [],
          env: {},
          descriptions: '',
          icons: '',
          baseUrl: transport === 'stdio' ? undefined : target,
          enabled: true
        })
        .catch(() => {})
    }
    newName.set('')
    newCommandOrUrl.set('')
    addOpen.set(false)
    pushToast({ title: `MCP server "${name}" added`, tone: 'success', durationMs: 2000 })
  }

  const inspectRedactedDiagnostics = async (serverName: string) => {
    selectedDiagServer.set(serverName)
    if (coreStatus().state === 'ready') {
      try {
        const diag = await createMcpClient().getServerDiagnostics(serverName)
        // Strict redaction boundary: show protocol era, transport, auth status ONLY — zero raw commands/env/tokens!
        redactedDiagSummary.set(
          `Transport: ${diag?.transport ?? 'unknown'} · Status: ${diag?.connectionState ?? 'idle'} · Era: ${diag?.era ?? 'unknown'} · Protocol: ${diag?.protocolVersion ?? 'n/a'} · Probe: ${diag?.probe?.outcome ?? 'not-run'}`
        )
        return
      } catch {
        // fallback below
      }
    }
    redactedDiagSummary.set(
      `Server "${serverName}": redacted diagnostic view (no raw env vars, args, or tokens exposed).`
    )
  }

  return (
    <SettingsPageShell
      title="MCP Servers"
      description="Manage Model Context Protocol servers, tools, resources, OAuth sign-in, and redacted diagnostics."
      action={
        <View class="flex-row items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Refresh"
            onPress={() => void refreshMcp()}
          />
          <Button
            testID="mcp-add-server-btn"
            variant="primary"
            size="sm"
            icon="plus"
            label="Add Server"
            onPress={() => addOpen.set(true)}
          />
        </View>
      }
    >
      <SettingsSectionCard title="Global MCP Runtime">
        <SettingsFieldRow
          label="Enable MCP"
          description="Allow agents to connect to configured MCP servers and invoke approved tools."
          control={
            <Switch
              testID="mcp-global-switch"
              checked={mcpEnabled()}
              onChange={(v) => void handleToggleGlobal(v)}
            />
          }
        />
        <View class="flex-row items-center gap-2">
          <Badge label={`${toolCount()} Tools`} variant="secondary" />
          <Badge label={`${resourceCount()} Resources`} variant="outline" />
          <Badge label={`${promptCount()} Prompts`} variant="outline" />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title={`Configured Servers (${servers().length})`}>
        <Each of={servers()}>
          {(srv) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2 flex-1">
                  <Text class="text-sm font-medium text-foreground">{srv().name}</Text>
                  <Badge label={srv().transport} variant="outline" />
                  <StatusPill
                    status={srv().running ? 'connected' : 'idle'}
                    label={srv().running ? 'Running' : 'Stopped'}
                  />
                </View>
                <Switch
                  checked={srv().enabled}
                  onChange={(checked) => {
                    servers.update((list) =>
                      list.map((s) => (s.name === srv().name ? { ...s, enabled: checked } : s))
                    )
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().setMcpServerEnabled(srv().name, checked)
                    }
                  }}
                />
              </View>

              <View class="flex-row items-center gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  label={srv().running ? 'Stop' : 'Start'}
                  onPress={() => {
                    if (coreStatus().state !== 'ready') return
                    const client = createMcpClient()
                    void (
                      srv().running ? client.stopServer(srv().name) : client.startServer(srv().name)
                    ).finally(() => void refreshMcp())
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="shield"
                  label="OAuth"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().startServerAuth(srv().name)
                    }
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="activity"
                  label="Diagnostics"
                  onPress={() => void inspectRedactedDiagnostics(srv().name)}
                />
                <Button
                  variant="ghost"
                  size="icon"
                  icon="trash-2"
                  accessibilityLabel={`Remove ${srv().name}`}
                  onPress={() => {
                    servers.update((list) => list.filter((s) => s.name !== srv().name))
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().removeMcpServer(srv().name)
                    }
                  }}
                />
              </View>
            </View>
          )}
        </Each>

        <If when={selectedDiagServer()}>
          {(name) => (
            <View class="rounded-lg border border-border bg-muted p-3 gap-1">
              <Text class="text-xs font-semibold text-foreground">
                Redacted Diagnostics · {name()}
              </Text>
              <Text class="text-xs text-muted-foreground">{redactedDiagSummary()}</Text>
            </View>
          )}
        </If>
      </SettingsSectionCard>

      <Dialog
        open={addOpen()}
        title="Add MCP Server"
        onClose={() => addOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => addOpen.set(false)} />
            <Button variant="primary" label="Add" onPress={() => void handleAddServer()} />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label="Server Name"
            value={newName()}
            placeholder="github-mcp"
            onChange={(v) => newName.set(v)}
          />
          <Select
            label="Transport"
            value={newTransport()}
            items={[
              { value: 'stdio', title: 'Local stdio' },
              { value: 'http', title: 'Streamable HTTP' },
              { value: 'sse', title: 'Legacy SSE' }
            ]}
            onChange={(v) => {
              if (v) newTransport.set(v as 'stdio' | 'http' | 'sse')
            }}
          />
          <Input
            label={newTransport() === 'stdio' ? 'Executable Command' : 'Endpoint URL'}
            value={newCommandOrUrl()}
            placeholder={
              newTransport() === 'stdio' ? 'npx -y @modelcontextprotocol/server' : 'https://...'
            }
            onChange={(v) => newCommandOrUrl.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
