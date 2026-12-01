import { invoke } from '@tauri-apps/api/core'
import { open as pickFolder } from '@tauri-apps/plugin-dialog'
import { type FormEvent, useEffect, useState } from 'react'
import * as api from './api.ts'
import Panel from './Panel.tsx'

type McpServers = Record<string, { command: string; args?: string[]; env?: Record<string, string>; disabled?: boolean }>

export type SettingsView = {
  base_url: string
  model: string
  enabled_tools: string[]
  approved_folders: string[]
  mcp_servers: McpServers
  has_api_key: boolean
  has_tavily_key: boolean
  tool_groups: [string, string][]
  notes_dir: string
}
type ConnectionReport = { models: string[]; model_found: boolean | null }
type TestState =
  | { kind: 'idle' }
  | { kind: 'testing' }
  | { kind: 'ok'; report: ConnectionReport }
  | { kind: 'error'; message: string }

type Props = { initial: SettingsView; onSaved: (s: SettingsView) => void; onClose: () => void }

const MCP_EXAMPLE = `{
  "time": { "command": "uvx", "args": ["mcp-server-time"] }
}`

export default function Settings({ initial, onSaved, onClose }: Props) {
  const [baseUrl, setBaseUrl] = useState(initial.base_url)
  const [model, setModel] = useState(initial.model)
  // Keys: null = leave the stored key alone; '' = remove it; text = replace it.
  const [apiKey, setApiKey] = useState<string | null>(null)
  const [tavilyKey, setTavilyKey] = useState<string | null>(null)
  const [enabledTools, setEnabledTools] = useState(initial.enabled_tools)
  const [folders, setFolders] = useState(initial.approved_folders)
  const [mcpText, setMcpText] = useState(
    Object.keys(initial.mcp_servers).length ? JSON.stringify(initial.mcp_servers, null, 2) : '',
  )
  const [mcp, setMcp] = useState<api.McpStatus | null>(null)
  const [test, setTest] = useState<TestState>({ kind: 'idle' })
  const [saveError, setSaveError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)

  // Poll while servers are starting so the status settles on its own.
  useEffect(() => {
    let timer = 0
    const poll = () =>
      api.mcpStatus().then((s) => {
        setMcp(s)
        if (s.starting) timer = window.setTimeout(poll, 1000)
      })
    void poll()
    return () => clearTimeout(timer)
  }, [])

  function parseMcp(): McpServers {
    if (!mcpText.trim()) return {}
    const value = JSON.parse(mcpText)
    if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Error('expected an object of servers')
    // Accept a pasted `{ "mcpServers": { ... } }` wrapper as well.
    return 'mcpServers' in value ? value.mcpServers : value
  }

  const input = () => ({
    base_url: baseUrl,
    model,
    api_key: apiKey,
    tavily_key: tavilyKey,
    enabled_tools: enabledTools,
    approved_folders: folders,
    mcp_servers: parseMcp(),
  })

  async function addFolder() {
    const picked = await pickFolder({ directory: true, multiple: false, title: 'Approve a folder for Archer to read' })
    if (typeof picked === 'string' && !folders.includes(picked)) setFolders([...folders, picked])
  }

  const toggleTool = (id: string, on: boolean) =>
    setEnabledTools(on ? [...enabledTools, id] : enabledTools.filter((t) => t !== id))

  async function runTest() {
    setTest({ kind: 'testing' })
    try {
      setTest({ kind: 'ok', report: await invoke<ConnectionReport>('test_connection', { input: input() }) })
    } catch (e) {
      setTest({ kind: 'error', message: String(e) })
    }
  }

  async function save(e: FormEvent) {
    e.preventDefault()
    setSaveError(null)
    let payload
    try {
      payload = input()
    } catch (err) {
      setSaveError(`MCP servers: ${err instanceof Error ? err.message : String(err)}`)
      return
    }
    setSaving(true)
    try {
      onSaved(await invoke<SettingsView>('save_settings', { input: payload }))
    } catch (err) {
      setSaveError(String(err))
    } finally {
      setSaving(false)
    }
  }

  const models = test.kind === 'ok' ? test.report.models : []

  return (
    <Panel title="Settings" onClose={onClose}>
      <form onSubmit={save}>
        <section className="fields">
          <label className="field">
            <span>Base URL</span>
            <input
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="http://dgx:8080/v1"
              spellCheck={false}
              autoFocus
            />
            <small>OpenAI-compatible endpoint, including the /v1 prefix.</small>
          </label>

          <SecretField
            label="API key"
            value={apiKey}
            onChange={setApiKey}
            stored={initial.has_api_key}
            hint="Stored in your OS keychain, never in a file."
          />

          <label className="field">
            <span>Model</span>
            <input
              value={model}
              onChange={(e) => setModel(e.target.value)}
              list="model-options"
              placeholder={models.length ? 'Pick or type a model id' : 'e.g. qwen3.8-27b'}
              spellCheck={false}
            />
            <datalist id="model-options">
              {models.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
            <small>Run Test Connection to load the server's models.</small>
          </label>
        </section>

        <section className="fields tools-section">
          <div className="field">
            <span>Tools</span>
            {initial.tool_groups.map(([id, label]) => (
              <label key={id} className="toggle">
                <input type="checkbox" checked={enabledTools.includes(id)} onChange={(e) => toggleTool(id, e.target.checked)} />
                {label}
              </label>
            ))}
          </div>

          <div className="field">
            <span>Approved folders</span>
            {folders.length === 0 ? (
              <small>None yet. The model can only read files inside folders you add here.</small>
            ) : (
              <ul className="folder-list">
                {folders.map((f) => (
                  <li key={f}>
                    <span title={f}>{f}</span>
                    <button type="button" className="btn ghost small-btn" onClick={() => setFolders(folders.filter((x) => x !== f))}>
                      Remove
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <div>
              <button type="button" className="btn small-btn" onClick={addFolder}>
                Add folder…
              </button>
            </div>
            <small>Notes are saved as Markdown in {initial.notes_dir}</small>
          </div>

          <SecretField
            label="Tavily API key"
            value={tavilyKey}
            onChange={setTavilyKey}
            stored={initial.has_tavily_key}
            hint="Enables web search with cited sources. Get a key at tavily.com."
          />

          <label className="field">
            <span>MCP servers</span>
            <textarea
              className="code-input"
              value={mcpText}
              onChange={(e) => setMcpText(e.target.value)}
              placeholder={MCP_EXAMPLE}
              spellCheck={false}
              rows={Math.min(14, Math.max(4, mcpText.split('\n').length + 1))}
            />
            <small>
              JSON in the usual <code>mcpServers</code> format. Each server runs as a local program with your user's permissions,
              so only add ones you trust. Values in <code>env</code> are stored in the settings file, not the keychain.
            </small>
            <McpStatusList status={mcp} />
          </label>
        </section>

        <TestResult state={test} model={model.trim()} />
        {saveError && <p className="status error" role="alert">{saveError}</p>}

        <footer className="panel-foot">
          <button type="button" className="btn" onClick={runTest} disabled={test.kind === 'testing'}>
            {test.kind === 'testing' ? 'Testing…' : 'Test Connection'}
          </button>
          <button type="submit" className="btn primary" disabled={saving}>
            {saving ? 'Saving…' : 'Save'}
          </button>
        </footer>
      </form>
    </Panel>
  )
}

function SecretField(props: {
  label: string
  value: string | null
  onChange: (v: string | null) => void
  stored: boolean
  hint: string
}) {
  const { value, onChange, stored } = props
  return (
    <label className="field">
      <span>{props.label}</span>
      <div className="row">
        <input
          type="password"
          value={value ?? ''}
          onChange={(e) => onChange(e.target.value)}
          placeholder={stored && value === null ? 'Saved in system keychain' : 'Optional'}
          autoComplete="off"
        />
        {stored && value === null && (
          <button type="button" className="btn ghost" onClick={() => onChange('')}>
            Remove
          </button>
        )}
      </div>
      <small>{value === '' && stored ? 'The saved key will be removed when you save.' : props.hint}</small>
    </label>
  )
}

function McpStatusList({ status }: { status: api.McpStatus | null }) {
  if (!status) return null
  if (status.starting) return <p className="status flush muted">Starting servers…</p>
  if (status.servers.length === 0) return null
  return (
    <ul className="mcp-status">
      {status.servers.map((s) => (
        <li key={s.name} className={s.error ? 'failed' : 'done'}>
          <span className="tool-dot" aria-hidden />
          <strong>{s.name}</strong>
          <span className="muted">{s.error ?? `${s.tools.length} tool${s.tools.length === 1 ? '' : 's'}`}</span>
        </li>
      ))}
    </ul>
  )
}

function TestResult({ state, model }: { state: TestState; model: string }) {
  if (state.kind === 'idle' || state.kind === 'testing') return null
  if (state.kind === 'error') return <p className="status error" role="alert">{state.message}</p>
  const { models, model_found } = state.report
  const count = `${models.length} model${models.length === 1 ? '' : 's'} available`
  if (model_found === false) {
    return <p className="status warn">Connected ({count}), but “{model}” is not one of them.</p>
  }
  return <p className="status ok">Connected · {count}{model_found ? `, including ${model}` : ''}.</p>
}
