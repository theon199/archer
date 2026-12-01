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
  writable_folders: string[]
  allowed_commands: AllowRule[]
  denied_patterns: string[]
  about_me: string
  mcp_servers: McpServers
  has_api_key: boolean
  has_tavily_key: boolean
  has_vision_key: boolean
  vision: boolean
  vision_base_url: string
  vision_model: string
  browser_cdp_url: string
  browser_path: string
  tool_groups: [string, string][]
  notes_dir: string
  fallback_endpoints: FallbackEndpoint[]
  /** Ids of fallbacks with a key in the keychain. */
  fallback_keys: string[]
  personas: Persona[]
  default_persona: string
  hooks: Hook[]
  hook_events: string[]
  disabled_skills: string[]
  persona_file: string
  has_persona_file: boolean
  skills_dir: string
}
export type AllowRule = { prefix: string; folder: string | null }
export type FallbackEndpoint = { id: string; name: string; base_url: string; model: string }
export type Persona = { name: string; prompt: string }
export type Hook = { event: string; command: string; timeout_secs: number }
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
  const [visionKey, setVisionKey] = useState<string | null>(null)
  const [vision, setVision] = useState(initial.vision)
  const [visionUrl, setVisionUrl] = useState(initial.vision_base_url)
  const [visionModel, setVisionModel] = useState(initial.vision_model)
  const [cdpUrl, setCdpUrl] = useState(initial.browser_cdp_url)
  const [browserPath, setBrowserPath] = useState(initial.browser_path)
  const [enabledTools, setEnabledTools] = useState(initial.enabled_tools)
  const [folders, setFolders] = useState(initial.approved_folders)
  const [writable, setWritable] = useState(initial.writable_folders)
  const [allowed, setAllowed] = useState(initial.allowed_commands)
  const [newPrefix, setNewPrefix] = useState('')
  const [deniedText, setDeniedText] = useState(initial.denied_patterns.join('\n'))
  const [aboutMe, setAboutMe] = useState(initial.about_me)
  const [mcpText, setMcpText] = useState(
    Object.keys(initial.mcp_servers).length ? JSON.stringify(initial.mcp_servers, null, 2) : '',
  )
  const [fallbacks, setFallbacks] = useState(initial.fallback_endpoints)
  // Per fallback id: absent = keep the stored key, '' = remove it, text = replace it.
  const [fallbackKeys, setFallbackKeys] = useState<Record<string, string>>({})
  const [personas, setPersonas] = useState(initial.personas)
  const [defaultPersona, setDefaultPersona] = useState(initial.default_persona)
  const [hooks, setHooks] = useState(initial.hooks)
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
    vision_key: visionKey,
    vision,
    vision_base_url: visionUrl,
    vision_model: visionModel,
    browser_cdp_url: cdpUrl,
    browser_path: browserPath,
    enabled_tools: enabledTools,
    approved_folders: folders,
    writable_folders: writable,
    allowed_commands: allowed,
    denied_patterns: deniedText.split('\n').map((l) => l.trim()).filter(Boolean),
    about_me: aboutMe,
    mcp_servers: parseMcp(),
    fallback_endpoints: fallbacks,
    fallback_keys: fallbackKeys,
    personas,
    default_persona: defaultPersona,
    hooks,
    disabled_skills: initial.disabled_skills,
  })

  async function pick(list: string[], set: (l: string[]) => void, title: string) {
    const picked = await pickFolder({ directory: true, multiple: false, title })
    if (typeof picked === 'string' && !list.includes(picked)) set([...list, picked])
  }

  function addPrefix() {
    const prefix = newPrefix.trim().split(/\s+/).join(' ')
    if (prefix && !allowed.some((r) => r.prefix === prefix && r.folder === null)) setAllowed([...allowed, { prefix, folder: null }])
    setNewPrefix('')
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

          <FallbackList
            items={fallbacks}
            onChange={setFallbacks}
            keys={fallbackKeys}
            onKeys={setFallbackKeys}
            stored={initial.fallback_keys}
          />

          <label className="field">
            <span>About me</span>
            <textarea
              className="code-input prose-input"
              value={aboutMe}
              onChange={(e) => setAboutMe(e.target.value)}
              placeholder="Your name, what you work on, how you like answers."
              rows={3}
            />
            <small>Always included in the system prompt.</small>
          </label>

          <PersonaList items={personas} onChange={setPersonas} defaultName={defaultPersona} onDefault={setDefaultPersona} />
          <small className="muted small-text">
            {initial.has_persona_file ? 'Also loading' : 'Optional: put a'} <code>PERSONA.md</code> in {initial.persona_file.replace(/[\\/]PERSONA\.md$/, '')}
            {initial.has_persona_file ? ' into every chat.' : ' to add it to every chat.'}
          </small>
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

          <FolderList
            label="Approved folders"
            empty="None yet. The model can only read files inside folders you add here."
            folders={folders}
            onChange={setFolders}
            onAdd={() => pick(folders, setFolders, 'Approve a folder for Archer to read')}
            hint={`Notes are saved as Markdown in ${initial.notes_dir}`}
          />

          <FolderList
            label="Writable folders"
            empty="None yet. The model can't change any files."
            folders={writable}
            onChange={setWritable}
            onAdd={() => pick(writable, setWritable, 'Let Archer edit files in a folder')}
            hint="The model can create and edit files only here, and asks you before each write. Writable folders are also readable."
          />

          <div className="field">
            <span>Allowed commands</span>
            {allowed.length > 0 && (
              <ul className="folder-list">
                {allowed.map((r, i) => (
                  <li key={`${r.prefix}-${r.folder}-${i}`}>
                    <span title={r.folder ?? 'any folder'}>
                      <code>{r.prefix}</code> <span className="muted">in {r.folder ?? 'any folder'}</span>
                    </span>
                    <button type="button" className="btn ghost small-btn" onClick={() => setAllowed(allowed.filter((_, j) => j !== i))}>
                      Remove
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <div className="row">
              <input
                value={newPrefix}
                onChange={(e) => setNewPrefix(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    addPrefix()
                  }
                }}
                placeholder="e.g. cargo test"
                spellCheck={false}
              />
              <button type="button" className="btn" onClick={addPrefix} disabled={!newPrefix.trim()}>
                Add
              </button>
            </div>
            <small>
              Commands starting with one of these run without asking. Commands that chain or redirect (<code>;</code>{' '}
              <code>|</code> <code>&amp;</code> <code>&gt;</code> <code>$</code>) always ask.
            </small>
          </div>

          <label className="field">
            <span>Blocked commands</span>
            <textarea
              className="code-input"
              value={deniedText}
              onChange={(e) => setDeniedText(e.target.value)}
              spellCheck={false}
              rows={Math.min(10, Math.max(3, deniedText.split('\n').length + 1))}
            />
            <small>
              One pattern per line, always refused. Matched on whole words anywhere in the command; <code>*</code> matches
              anything.
            </small>
          </label>

          <SecretField
            label="Tavily API key"
            value={tavilyKey}
            onChange={setTavilyKey}
            stored={initial.has_tavily_key}
            hint="Enables web search with cited sources. Get a key at tavily.com."
          />

          <div className="field">
            <span>Images and vision</span>
            <label className="toggle">
              <input type="checkbox" checked={vision} onChange={(e) => setVision(e.target.checked)} />
              Model accepts images
            </label>
            <small>
              Turn on when the main model can see images (for example a Qwen-VL or Llama Vision model). Pasted images and screen
              captures are then sent to it. When it is off, images are only accepted if a vision endpoint is set below.
            </small>
          </div>
          <label className="field">
            <span>Vision endpoint (optional)</span>
            <input value={visionUrl} onChange={(e) => setVisionUrl(e.target.value)} placeholder="http://dgx:8081/v1" spellCheck={false} />
            <small>A separate OpenAI-compatible server for the vision_analyze tool. Empty uses the main model.</small>
          </label>
          {visionUrl.trim() !== '' && (
            <>
              <label className="field">
                <span>Vision model</span>
                <input value={visionModel} onChange={(e) => setVisionModel(e.target.value)} placeholder={model || 'model name'} spellCheck={false} />
              </label>
              <SecretField
                label="Vision endpoint API key"
                value={visionKey}
                onChange={setVisionKey}
                stored={initial.has_vision_key}
                hint="Leave empty if the server needs no key."
              />
            </>
          )}

          <label className="field">
            <span>Browser DevTools URL (optional)</span>
            <input value={cdpUrl} onChange={(e) => setCdpUrl(e.target.value)} placeholder="http://127.0.0.1:9222" spellCheck={false} />
            <small>
              Attach the browser tools to a browser you started with <code>--remote-debugging-port</code>. Empty launches an installed
              Chrome, Chromium, Brave or Edge with its own Archer profile.
            </small>
          </label>
          <label className="field">
            <span>Browser program (optional)</span>
            <input value={browserPath} onChange={(e) => setBrowserPath(e.target.value)} placeholder="Found automatically" spellCheck={false} />
          </label>

          <HookList items={hooks} onChange={setHooks} events={initial.hook_events} />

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

/** Extra model endpoints tried in order when the main one fails. */
function FallbackList(props: {
  items: FallbackEndpoint[]
  onChange: (f: FallbackEndpoint[]) => void
  keys: Record<string, string>
  onKeys: (k: Record<string, string>) => void
  stored: string[]
}) {
  const { items, onChange, keys, onKeys } = props
  const update = (i: number, patch: Partial<FallbackEndpoint>) => onChange(items.map((f, j) => (j === i ? { ...f, ...patch } : f)))
  const move = (i: number, by: number) => {
    const next = [...items]
    ;[next[i], next[i + by]] = [next[i + by], next[i]]
    onChange(next)
  }
  return (
    <div className="field">
      <span>Fallback endpoints</span>
      {items.map((f, i) => (
        <div key={f.id} className="stack-card">
          <div className="row">
            <input value={f.name} onChange={(e) => update(i, { name: e.target.value })} placeholder="Name, e.g. laptop Ollama" aria-label="Fallback name" />
            <button type="button" className="btn ghost small-btn" disabled={i === 0} onClick={() => move(i, -1)} aria-label="Move up">
              ↑
            </button>
            <button type="button" className="btn ghost small-btn" disabled={i === items.length - 1} onClick={() => move(i, 1)} aria-label="Move down">
              ↓
            </button>
            <button type="button" className="btn ghost small-btn" onClick={() => onChange(items.filter((_, j) => j !== i))}>
              Remove
            </button>
          </div>
          <input value={f.base_url} onChange={(e) => update(i, { base_url: e.target.value })} placeholder="http://laptop:11434/v1" spellCheck={false} aria-label="Fallback base URL" />
          <input value={f.model} onChange={(e) => update(i, { model: e.target.value })} placeholder="Model (blank: same as above)" spellCheck={false} aria-label="Fallback model" />
          <SecretField
            label="API keys"
            value={keys[f.id] ?? null}
            onChange={(v) => {
              const next = { ...keys }
              if (v === null) delete next[f.id]
              else next[f.id] = v
              onKeys(next)
            }}
            stored={props.stored.includes(f.id)}
            hint="Several keys? Separate them with commas; on a rate limit the next key is tried."
          />
        </div>
      ))}
      <div>
        <button
          type="button"
          className="btn small-btn"
          onClick={() => onChange([...items, { id: crypto.randomUUID(), name: '', base_url: '', model: '' }])}
        >
          Add fallback…
        </button>
      </div>
      <small>
        If the main endpoint refuses the connection, times out, or answers 5xx or 429, the turn is retried on these in order, and the
        chat says which one answered. The main API key field also takes several comma-separated keys.
      </small>
    </div>
  )
}

function PersonaList(props: { items: Persona[]; onChange: (p: Persona[]) => void; defaultName: string; onDefault: (n: string) => void }) {
  const { items, onChange } = props
  const update = (i: number, patch: Partial<Persona>) => onChange(items.map((p, j) => (j === i ? { ...p, ...patch } : p)))
  return (
    <div className="field">
      <span>Personas</span>
      {items.map((p, i) => (
        <div key={i} className="stack-card">
          <div className="row">
            <input value={p.name} onChange={(e) => update(i, { name: e.target.value })} placeholder="Name" aria-label="Persona name" />
            <button type="button" className="btn ghost small-btn" onClick={() => onChange(items.filter((_, j) => j !== i))}>
              Remove
            </button>
          </div>
          <textarea
            className="code-input prose-input"
            rows={2}
            value={p.prompt}
            onChange={(e) => update(i, { prompt: e.target.value })}
            placeholder="How Archer should talk and work with this persona"
            aria-label="Persona prompt"
          />
        </div>
      ))}
      <div className="row">
        <button type="button" className="btn small-btn" onClick={() => onChange([...items, { name: '', prompt: '' }])}>
          Add persona
        </button>
        <select className="folder-select" value={props.defaultName} onChange={(e) => props.onDefault(e.target.value)} aria-label="Default persona">
          <option value="">No default persona</option>
          {items.filter((p) => p.name.trim()).map((p) => (
            <option key={p.name} value={p.name}>
              Default: {p.name}
            </option>
          ))}
        </select>
      </div>
      <small>Each chat can pick its own from the header or with /persona; new chats use the default.</small>
    </div>
  )
}

function HookList(props: { items: Hook[]; onChange: (h: Hook[]) => void; events: string[] }) {
  const { items, onChange } = props
  const update = (i: number, patch: Partial<Hook>) => onChange(items.map((h, j) => (j === i ? { ...h, ...patch } : h)))
  return (
    <div className="field">
      <span>Hooks</span>
      {items.map((h, i) => (
        <div key={i} className="row">
          <select className="folder-select" value={h.event} onChange={(e) => update(i, { event: e.target.value })} aria-label="Hook event">
            {props.events.map((e) => (
              <option key={e} value={e}>
                {e}
              </option>
            ))}
          </select>
          <input value={h.command} onChange={(e) => update(i, { command: e.target.value })} placeholder="./check.sh" spellCheck={false} aria-label="Hook command" />
          <input
            type="number"
            min={1}
            max={600}
            value={h.timeout_secs}
            onChange={(e) => update(i, { timeout_secs: Number(e.target.value) || 10 })}
            style={{ width: 70 }}
            aria-label="Timeout in seconds"
            title="Timeout in seconds"
          />
          <button type="button" className="btn ghost small-btn" onClick={() => onChange(items.filter((_, j) => j !== i))}>
            Remove
          </button>
        </div>
      ))}
      <div>
        <button type="button" className="btn small-btn" onClick={() => onChange([...items, { event: 'before_tool', command: '', timeout_secs: 10 }])}>
          Add hook
        </button>
      </div>
      <small>
        Shell commands that get a JSON payload on stdin (event, chat id, tool and arguments). A <code>before_tool</code> hook that exits
        non-zero or times out blocks the call, and its output is shown as the reason. The others only observe. Timeouts are in seconds.
      </small>
    </div>
  )
}

function FolderList(props: {
  label: string
  empty: string
  folders: string[]
  onChange: (f: string[]) => void
  onAdd: () => void
  hint: string
}) {
  const { folders, onChange } = props
  return (
    <div className="field">
      <span>{props.label}</span>
      {folders.length === 0 ? (
        <small>{props.empty}</small>
      ) : (
        <ul className="folder-list">
          {folders.map((f) => (
            <li key={f}>
              <span title={f}>{f}</span>
              <button type="button" className="btn ghost small-btn" onClick={() => onChange(folders.filter((x) => x !== f))}>
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      <div>
        <button type="button" className="btn small-btn" onClick={props.onAdd}>
          Add folder…
        </button>
      </div>
      <small>{props.hint}</small>
    </div>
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
