import { invoke } from '@tauri-apps/api/core'
import { homeDir } from '@tauri-apps/api/path'
import { open as pickFolder } from '@tauri-apps/plugin-dialog'
import { type FormEvent, useEffect, useState } from 'react'
import { Activity, Bot, Globe, Hand, HardDrive, Loader2, Mic, Palette, Plug, ScanEye, ShieldAlert, ShieldCheck, SlidersHorizontal, type LucideIcon } from 'lucide-react'
import * as api from './api.ts'
import Panel, { CloseButton } from './Panel.tsx'
import { MOBILE } from './platform.ts'
import { FONT_SIZES, type Prefs } from './prefs.ts'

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
  stt: '' | 'local' | 'api'
  whisper_model: string
  whisper_bin: string
  tts: '' | 'local' | 'api'
  piper_voice: string
  piper_bin: string
  speech_base_url: string
  stt_model: string
  tts_model: string
  tts_voice: string
  hands_free: boolean
  speak_replies: boolean
  wake_word: boolean
  wake_word_model: string
  wake_word_threshold: number
  x_search_model: string
  docker_image: string
  has_xai_key: boolean
  has_speech_key: boolean
  has_brave_key: boolean
  search_backends: string[]
  searxng_url: string
  search_keyless_mcp_added: boolean
  /** Every search backend: (id, label). */
  search_backend_list: [string, string][]
  /** (id, name, base URL, suggested model) */
  cloud_presets: [string, string, string, string][]
  permission_mode: api.PermissionMode
}
/** The voice, wake word, X search and coding fields, edited as one object. */
type Extras = Pick<
  SettingsView,
  | 'stt' | 'whisper_model' | 'whisper_bin' | 'tts' | 'piper_voice' | 'piper_bin' | 'speech_base_url' | 'stt_model' | 'tts_model'
  | 'tts_voice' | 'hands_free' | 'speak_replies' | 'wake_word' | 'wake_word_model' | 'wake_word_threshold' | 'x_search_model' | 'docker_image'
>
const EXTRA_KEYS: (keyof Extras)[] = [
  'stt', 'whisper_model', 'whisper_bin', 'tts', 'piper_voice', 'piper_bin', 'speech_base_url', 'stt_model', 'tts_model', 'tts_voice',
  'hands_free', 'speak_replies', 'wake_word', 'wake_word_model', 'wake_word_threshold', 'x_search_model', 'docker_image',
]
export type AllowRule = { prefix: string; folder: string | null }
export type FallbackEndpoint = { id: string; name: string; base_url: string; model: string }
export type Persona = { name: string; prompt: string }
export type Hook = { event: string; command: string; timeout_secs: number }
type ConnectionReport = { models: string[]; model_found: boolean | null }
type TestState =
  | { kind: 'idle' }
  | { kind: 'testing' }
  | { kind: 'ok'; report: ConnectionReport; ms: number }
  | { kind: 'error'; message: string }

type Props = {
  /** The tab to open on. */
  tab?: SettingsTab
  initial: SettingsView
  /** Appearance: applied and saved as soon as it changes, apart from Save. */
  prefs: Prefs
  onPrefs: (p: Prefs) => void
  onSaved: (s: SettingsView) => void
  onClose: () => void
}

export type SettingsTab = 'connection' | 'appearance' | 'profile' | 'tools' | 'search' | 'vision' | 'voice' | 'advanced'
const PERMISSION_MODES: [api.PermissionMode, string, string, LucideIcon][] = [
  ['ask', 'Ask every time', 'Every file change, command and script waits for your click.', Hand],
  ['auto_edits', 'Auto-approve file edits', 'Creating, editing, moving, copying and trashing files in writable folders just happens. Commands still ask.', ShieldCheck],
  ['full', 'Full access', 'File changes, commands and scripts all run without asking. Use when you trust the model with this Mac.', ShieldAlert],
]

const TABS: [SettingsTab, string, LucideIcon][] = [
  ['connection', 'Connection', Plug],
  ['appearance', 'Appearance', Palette],
  ['profile', 'Profile', Bot],
  ['tools', 'Permissions', ShieldCheck],
  ['search', 'Search', Globe],
  ['vision', 'Vision & browser', ScanEye],
  ['voice', 'Voice', Mic],
  ['advanced', 'Advanced', SlidersHorizontal],
]

const MCP_EXAMPLE = `{
  "time": { "command": "uvx", "args": ["mcp-server-time"] }
}`

export default function Settings({ tab: firstTab, initial, prefs, onPrefs, onSaved, onClose }: Props) {
  const [tab, setTab] = useState<SettingsTab>(firstTab ?? 'connection')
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
  const [permissionMode, setPermissionMode] = useState(initial.permission_mode)
  const [home, setHome] = useState<string | null>(null)
  useEffect(() => {
    homeDir().then((h) => setHome(h.replace(/\/$/, '')), () => {})
  }, [])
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
  const [extras, setExtras] = useState<Extras>(() => Object.fromEntries(EXTRA_KEYS.map((k) => [k, initial[k]])) as Extras)
  const setExtra = <K extends keyof Extras>(k: K, v: Extras[K]) => setExtras((e) => ({ ...e, [k]: v }))
  const [xaiKey, setXaiKey] = useState<string | null>(null)
  const [speechKey, setSpeechKey] = useState<string | null>(null)
  const [braveKey, setBraveKey] = useState<string | null>(null)
  const [searchOrder, setSearchOrder] = useState(initial.search_backends)
  const [searxng, setSearxng] = useState(initial.searxng_url)
  const [perms, setPerms] = useState<api.Permissions | null>(null)
  const [coding, setCoding] = useState<api.CodingStatus | null>(null)
  useEffect(() => {
    api.computerPermissions().then(setPerms, () => {})
    api.codingStatus(null).then(setCoding, () => {})
  }, [])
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
    ...extras,
    xai_key: xaiKey,
    speech_key: speechKey,
    brave_key: braveKey,
    search_backends: searchOrder,
    searxng_url: searxng,
    search_keyless_mcp_added: initial.search_keyless_mcp_added,
    permission_mode: permissionMode,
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
    const t0 = performance.now()
    try {
      const report = await invoke<ConnectionReport>('test_connection', { input: input() })
      setTest({ kind: 'ok', report, ms: Math.round(performance.now() - t0) })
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
      setTab('advanced')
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
  const current = TABS.find((t) => t[0] === tab)!

  return (
    <Panel title="Settings" onClose={onClose} className="settings" bare>
      <nav className="settings-rail" aria-label="Settings sections">
        <h2>Settings</h2>
        {TABS.map(([id, label, Icon]) => (
          <button key={id} type="button" className="rail-item" aria-current={tab === id ? 'page' : undefined} onClick={() => setTab(id)}>
            <Icon size={15} strokeWidth={1.5} aria-hidden /> {label}
          </button>
        ))}
      </nav>
      <form className="settings-main" onSubmit={save}>
        <header className="panel-head">
          <h2>{current[1]}</h2>
          <CloseButton label="Settings" onClose={onClose} />
        </header>
        {/* Keyed by tab so each tab opens at its top, not at the last tab's scroll position. */}
        <div className="settings-scroll" key={tab}>
          {tab === 'connection' && (
            <section className="fields">
              <label className="field">
                <span>Base URL</span>
                <input
                  className="mono"
                  value={baseUrl}
                  onChange={(e) => setBaseUrl(e.target.value)}
                  placeholder="http://dgx:8080/v1"
                  spellCheck={false}
                  autoFocus={!MOBILE}
                />
                <small>OpenAI-compatible endpoint, including the /v1 prefix.</small>
              </label>

              <SecretField
                label="API key"
                value={apiKey}
                onChange={setApiKey}
                stored={initial.has_api_key}
                hint="Optional. Stored in your OS keychain, never in a file."
              />

              <label className="field">
                <span>Model ID</span>
                <input
                  className="mono"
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
                <small>Test the connection to load the server's models.</small>
              </label>

              <div className="conn-test">
                <button type="button" className="btn" onClick={runTest} disabled={test.kind === 'testing'}>
                  {test.kind === 'testing' ? <Loader2 size={14} strokeWidth={1.5} className="animate-spin" /> : <Activity size={14} strokeWidth={1.5} />}
                  {test.kind === 'testing' ? 'Testing…' : 'Test connection'}
                </button>
                <TestResult state={test} model={model.trim()} />
              </div>

              <FallbackList
                items={fallbacks}
                onChange={setFallbacks}
                keys={fallbackKeys}
                onKeys={setFallbackKeys}
                stored={initial.fallback_keys}
                presets={initial.cloud_presets}
              />
            </section>
          )}

          {tab === 'appearance' && (
            <section className="fields">
              <div className="field">
                <span>Sidebar on start</span>
                <div className="seg" role="group" aria-label="Sidebar on start">
                  {([true, false] as const).map((open) => (
                    <button key={String(open)} type="button" aria-pressed={prefs.sidebarOpen === open} onClick={() => onPrefs({ ...prefs, sidebarOpen: open })}>
                      {open ? 'Open' : 'Collapsed'}
                    </button>
                  ))}
                </div>
                <small>{MOBILE ? 'On a narrow screen the sidebar opens as a drawer from the button at the top left.' : 'Toggle it any time with ⌘B.'}</small>
              </div>
              <div className="field">
                <span>Chat text size</span>
                <div className="seg" role="group" aria-label="Chat text size">
                  {FONT_SIZES.map((size) => (
                    <button key={size} type="button" aria-pressed={prefs.fontSize === size} onClick={() => onPrefs({ ...prefs, fontSize: size })}>
                      {size}px
                    </button>
                  ))}
                </div>
                <small>Applies right away. Appearance is saved on this device, separate from the settings file.</small>
              </div>
              <div className="field">
                <span>Tokens per second</span>
                <div className="seg" role="group" aria-label="Tokens per second">
                  {([true, false] as const).map((on) => (
                    <button key={String(on)} type="button" aria-pressed={prefs.tokenRate === on} onClick={() => onPrefs({ ...prefs, tokenRate: on })}>
                      {on ? 'Show' : 'Hide'}
                    </button>
                  ))}
                </div>
                <small>A live tok/s reading beside the model while a reply streams.</small>
              </div>
            </section>
          )}

          {tab === 'profile' && (
            <section className="fields">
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
              <small>
                {initial.has_persona_file ? 'Also loading' : 'Optional: put a'} <code>PERSONA.md</code> in {initial.persona_file.replace(/[\\/]PERSONA\.md$/, '')}
                {initial.has_persona_file ? ' into every chat.' : ' to add it to every chat.'}
              </small>
            </section>
          )}

          {tab === 'tools' && (
            <section className="fields">
              {/* Permission modes cover file edits and commands, which the iPhone app doesn't have. */}
              {!MOBILE && <div className="field">
                <span>When Archer changes things</span>
                <div className="mode-cards" role="radiogroup" aria-label="Permission mode">
                  {PERMISSION_MODES.map(([id, title, body, Icon]) => (
                    <button
                      key={id}
                      type="button"
                      role="radio"
                      aria-checked={permissionMode === id}
                      className={`mode-card ${id}`}
                      onClick={() => setPermissionMode(id)}
                    >
                      <Icon size={16} strokeWidth={1.5} aria-hidden />
                      <span className="mode-title">{title}</span>
                      <span className="mode-body">{body}</span>
                    </button>
                  ))}
                </div>
                <small>
                  Blocked commands are refused and permanent deletes ask in every mode. Scheduled tasks keep their own
                  pre-approvals. Every action is logged in the Journal, and file edits can be rolled back per turn.
                </small>
              </div>}

              {!MOBILE && <div className="field">
                <span>Your Mac</span>
                {home && (
                  <div className="row flex-wrap">
                    <button
                      type="button"
                      className="btn small-btn"
                      disabled={folders.includes(home) || writable.includes(home)}
                      onClick={() => setFolders([...folders, home])}
                    >
                      Let Archer read my home folder
                    </button>
                    <button type="button" className="btn small-btn" disabled={writable.includes(home)} onClick={() => setWritable([...writable, home])}>
                      Let Archer change files in my home folder
                    </button>
                  </div>
                )}
                <small>
                  Adds <code>{home ?? '~'}</code> to the folder lists below, which covers Desktop, Documents, Downloads and your
                  projects. Pick <code>/</code> with Add folder for the whole disk.
                </small>
                {perms && perms.accessibility !== null && (
                  <div className="row">
                    <button type="button" className="btn ghost small-btn" onClick={() => void api.openPrivacyPane('files')}>
                      <HardDrive size={13} strokeWidth={1.5} aria-hidden /> Open Full Disk Access
                    </button>
                    <small>macOS still guards Desktop, Documents, Downloads and iCloud. Add Archer there once so it is never blocked.</small>
                  </div>
                )}
              </div>}

              <div className="field">
                <span>Tools</span>
                {initial.tool_groups.map(([id, label]) => (
                  <label key={id} className="toggle">
                    <input type="checkbox" checked={enabledTools.includes(id)} onChange={(e) => toggleTool(id, e.target.checked)} />
                    {label}
                  </label>
                ))}
              </div>

              {/* Folders, shell commands, desktop control and Docker are desktop-only. */}
              {!MOBILE && (<>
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

              <div className="field">
                <span>Desktop control</span>
                <small>
                  Turn on "Control the mouse, keyboard and apps" above to let the model click, type and switch apps. Every action
                  asks first unless you choose Allow for this chat, and it never types into password fields.
                </small>
                {perms && perms.accessibility !== null && (
                  <div className="perm-list">
                    <PermissionRow label="Accessibility" granted={perms.accessibility} onOpen={() => void api.openPrivacyPane('accessibility')} />
                    <PermissionRow label="Screen Recording" granted={perms.screen_recording} onOpen={() => void api.openPrivacyPane('screen')} />
                  </div>
                )}
              </div>

              <label className="field">
                <span>Coding mode sandbox image</span>
                <input className="mono" value={extras.docker_image} onChange={(e) => setExtra('docker_image', e.target.value)} spellCheck={false} />
                <small>
                  {coding?.sandboxed
                    ? 'Docker is running: in coding mode, commands in the project run in this image with only the project folder mounted. '
                    : `${coding?.docker_note ?? 'Checking Docker…'} Without it, coding mode still works but each command asks first. `}
                  The default image is large (several GB, pulled on first use); smaller ones like rust:1, node:22 or python:3.12 work too.
                </small>
              </label>
              </>)}
            </section>
          )}

          {tab === 'search' && (
            <section className="fields">
              <SearchBackends all={initial.search_backend_list} order={searchOrder} onChange={setSearchOrder} />
              <label className="field">
                <span>SearXNG URL (optional)</span>
                <input className="mono" value={searxng} onChange={(e) => setSearxng(e.target.value)} placeholder="http://nas:8888" spellCheck={false} />
                <small>Your own SearXNG instance with JSON output turned on (search.formats includes json). The most reliable free option.</small>
              </label>
              <SecretField
                label="Brave Search API key (optional)"
                value={braveKey}
                onChange={setBraveKey}
                stored={initial.has_brave_key}
                hint="From api-dashboard.search.brave.com. Used when the Brave backend is on."
              />
              <SecretField
                label="Tavily API key (optional)"
                value={tavilyKey}
                onChange={setTavilyKey}
                stored={initial.has_tavily_key}
                hint="From tavily.com. Used when the Tavily backend is on."
              />
              <SecretField
                label="xAI API key (X search)"
                value={xaiKey}
                onChange={setXaiKey}
                stored={initial.has_xai_key}
                hint="Optional. Adds an x_search tool (with the web tools) that searches posts on X. Get a key at console.x.ai."
              />
              {(initial.has_xai_key || (xaiKey ?? '') !== '') && (
                <label className="field">
                  <span>X search model</span>
                  <input className="mono" value={extras.x_search_model} onChange={(e) => setExtra('x_search_model', e.target.value)} spellCheck={false} />
                </label>
              )}
            </section>
          )}

          {tab === 'vision' && (
            <section className="fields">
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
                <input className="mono" value={visionUrl} onChange={(e) => setVisionUrl(e.target.value)} placeholder="http://dgx:8081/v1" spellCheck={false} />
                <small>A separate OpenAI-compatible server for the vision_analyze tool. Empty uses the main model.</small>
              </label>
              {visionUrl.trim() !== '' && (
                <>
                  <label className="field">
                    <span>Vision model</span>
                    <input className="mono" value={visionModel} onChange={(e) => setVisionModel(e.target.value)} placeholder={model || 'model name'} spellCheck={false} />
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
              {!MOBILE && (<>
              <label className="field">
                <span>Browser DevTools URL (optional)</span>
                <input className="mono" value={cdpUrl} onChange={(e) => setCdpUrl(e.target.value)} placeholder="http://127.0.0.1:9222" spellCheck={false} />
                <small>
                  Attach the browser tools to a browser you started with <code>--remote-debugging-port</code>. Empty launches an installed
                  Chrome, Chromium, Brave or Edge with its own Archer profile.
                </small>
              </label>
              <label className="field">
                <span>Browser program (optional)</span>
                <input className="mono" value={browserPath} onChange={(e) => setBrowserPath(e.target.value)} placeholder="Found automatically" spellCheck={false} />
              </label>
              </>)}
            </section>
          )}

          {tab === 'voice' && (
            <section className="fields">
              <VoiceFields
                extras={extras}
                set={setExtra}
                speechKey={speechKey}
                onSpeechKey={setSpeechKey}
                hasSpeechKey={initial.has_speech_key}
                mac={perms?.accessibility !== null && perms !== null}
              />
            </section>
          )}

          {tab === 'advanced' && (
            <section className="fields">
              {!MOBILE && <HookList items={hooks} onChange={setHooks} events={initial.hook_events} />}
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
                  JSON in the usual <code>mcpServers</code> format.{' '}
                  {MOBILE ? 'Only servers reached by URL work on iPhone; local programs need the desktop app.' : "Each server runs as a local program with your user's permissions, so only add ones you trust."} Values in <code>env</code> are stored in the settings file, not the keychain.
                </small>
                <McpStatusList status={mcp} />
              </label>
            </section>
          )}
        </div>

        <footer className="panel-foot">
          {saveError && <p className="status error" role="alert">{saveError}</p>}
          <button type="button" className="btn ghost" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="btn primary" disabled={saving}>
            {saving ? 'Saving…' : 'Save changes'}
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
  presets: [string, string, string, string][]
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
        {props.presets
          .filter(([id]) => !items.some((f) => f.id === id))
          .map(([id, name, base_url, model]) => (
            <button key={id} type="button" className="btn ghost small-btn" onClick={() => onChange([...items, { id, name, base_url, model }])}>
              + {name}
            </button>
          ))}
      </div>
      <small>
        If the main endpoint refuses the connection, times out, or answers 5xx or 429, the turn is retried on these in order, and the
        chat says which one answered. The main API key field also takes several comma-separated keys. The OpenRouter, OpenAI and
        Anthropic buttons are optional cloud presets: each needs its own key, and Archer works fully without them.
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

/** Web search backends: which are on, in the order they are tried. */
function SearchBackends(props: { all: [string, string][]; order: string[]; onChange: (o: string[]) => void }) {
  const { order, onChange } = props
  const rows = [...order.map((id) => props.all.find((b) => b[0] === id)).filter((b): b is [string, string] => !!b), ...props.all.filter(([id]) => !order.includes(id))]
  const move = (id: string, by: number) => {
    const i = order.indexOf(id)
    const next = [...order]
    ;[next[i], next[i + by]] = [next[i + by], next[i]]
    onChange(next)
  }
  return (
    <div className="field">
      <span>Web search</span>
      {rows.map(([id, label]) => {
        const i = order.indexOf(id)
        return (
          <div key={id} className="row search-row">
            <label className="toggle">
              <input type="checkbox" checked={i >= 0} onChange={(e) => onChange(e.target.checked ? [...order, id] : order.filter((x) => x !== id))} />
              {label}
            </label>
            {i >= 0 && (
              <>
                <button type="button" className="btn ghost small-btn" disabled={i === 0} onClick={() => move(id, -1)} aria-label={`Move ${label} up`}>
                  ↑
                </button>
                <button type="button" className="btn ghost small-btn" disabled={i === order.length - 1} onClick={() => move(id, 1)} aria-label={`Move ${label} down`}>
                  ↓
                </button>
              </>
            )}
          </div>
        )
      })}
      <small>
        web_search tries these top to bottom until one returns results. Backends needing a key or URL are skipped until you add one.
        Keyless engines sometimes show bot checks; then the next one is tried, and the local browser (when the browser tools are on)
        is the last resort.
      </small>
    </div>
  )
}

function PermissionRow({ label, granted, onOpen }: { label: string; granted: boolean | null; onOpen: () => void }) {
  return (
    <div className="row perm-row">
      <span className={granted ? 'status ok flush' : 'status warn flush'}>
        {label}: {granted ? 'allowed' : 'not allowed yet'}
      </span>
      {!granted && (
        <button type="button" className="btn ghost small-btn" onClick={onOpen}>
          Open System Settings
        </button>
      )}
    </div>
  )
}

/** A file path with a Choose button. */
function PathField(props: { label: string; value: string; onChange: (v: string) => void; placeholder: string; hint?: string }) {
  async function choose() {
    const picked = await pickFolder({ directory: false, multiple: false, title: props.label })
    if (typeof picked === 'string') props.onChange(picked)
  }
  return (
    <label className="field">
      <span>{props.label}</span>
      <div className="row">
        <input value={props.value} onChange={(e) => props.onChange(e.target.value)} placeholder={props.placeholder} spellCheck={false} />
        <button type="button" className="btn ghost" onClick={() => void choose()}>
          Choose…
        </button>
      </div>
      {props.hint && <small>{props.hint}</small>}
    </label>
  )
}

function VoiceFields(props: {
  extras: Extras
  set: <K extends keyof Extras>(k: K, v: Extras[K]) => void
  speechKey: string | null
  onSpeechKey: (v: string | null) => void
  hasSpeechKey: boolean
  mac: boolean
}) {
  const { extras: e, set } = props
  const api_ = e.stt === 'api' || e.tts === 'api'
  return (
    <div className="field voice-fields">
      <span>Voice</span>
      <small>
        {MOBILE ? 'Off until set up. On iPhone it uses an OpenAI-compatible speech endpoint.' : <>Off until set up. Run <code>make setup</code> for a guided walkthrough with model downloads, or fill these in.</>}
        {props.mac && (
          <>
            {' '}
            <button type="button" className="link-btn" onClick={() => void api.openPrivacyPane('microphone')}>
              Microphone permission
            </button>
          </>
        )}
      </small>
      <label className="field">
        <span>Speech to text</span>
        <select className="folder-select" value={e.stt} onChange={(x) => set('stt', x.target.value as Extras['stt'])}>
          <option value="">Off</option>
          {!MOBILE && <option value="local">Local (whisper.cpp)</option>}
          <option value="api">OpenAI-compatible API</option>
        </select>
      </label>
      {e.stt === 'local' && (
        <>
          <PathField label="whisper.cpp model" value={e.whisper_model} onChange={(v) => set('whisper_model', v)} placeholder="ggml-base.en.bin" />
          <label className="field">
            <span>whisper.cpp program (optional)</span>
            <input value={e.whisper_bin} onChange={(x) => set('whisper_bin', x.target.value)} placeholder="whisper-cli on PATH" spellCheck={false} />
            <small>macOS: brew install whisper-cpp. Elsewhere, build it from github.com/ggml-org/whisper.cpp.</small>
          </label>
        </>
      )}
      <label className="field">
        <span>Spoken replies</span>
        <select className="folder-select" value={e.tts} onChange={(x) => set('tts', x.target.value as Extras['tts'])}>
          <option value="">Off</option>
          {!MOBILE && <option value="local">Local (Piper)</option>}
          <option value="api">OpenAI-compatible API</option>
        </select>
      </label>
      {e.tts === 'local' && (
        <>
          <PathField label="Piper voice (.onnx)" value={e.piper_voice} onChange={(v) => set('piper_voice', v)} placeholder="en_US-lessac-medium.onnx" hint="Keep its .onnx.json next to it." />
          <label className="field">
            <span>Piper program (optional)</span>
            <input value={e.piper_bin} onChange={(x) => set('piper_bin', x.target.value)} placeholder="piper on PATH" spellCheck={false} />
            <small>Install with python3 -m pip install piper-tts.</small>
          </label>
        </>
      )}
      {api_ && (
        <>
          <label className="field">
            <span>Speech endpoint</span>
            <input value={e.speech_base_url} onChange={(x) => set('speech_base_url', x.target.value)} placeholder="https://api.openai.com/v1" spellCheck={false} />
            <small>Uses /audio/transcriptions and /audio/speech.</small>
          </label>
          <SecretField label="Speech API key" value={props.speechKey} onChange={props.onSpeechKey} stored={props.hasSpeechKey} hint="Stored in your OS keychain." />
          <div className="row">
            {e.stt === 'api' && <input value={e.stt_model} onChange={(x) => set('stt_model', x.target.value)} aria-label="Transcription model" placeholder="whisper-1" />}
            {e.tts === 'api' && <input value={e.tts_model} onChange={(x) => set('tts_model', x.target.value)} aria-label="Speech model" placeholder="tts-1" />}
            {e.tts === 'api' && <input value={e.tts_voice} onChange={(x) => set('tts_voice', x.target.value)} aria-label="Voice" placeholder="alloy" />}
          </div>
        </>
      )}
      {e.stt !== '' && (
        <label className="toggle">
          <input type="checkbox" checked={e.hands_free} onChange={(x) => set('hands_free', x.target.checked)} />
          Hands-free: stop when I pause, and listen again after each spoken reply
        </label>
      )}
      {e.tts !== '' && (
        <label className="toggle">
          <input type="checkbox" checked={e.speak_replies} onChange={(x) => set('speak_replies', x.target.checked)} />
          Read replies aloud when I talk
        </label>
      )}
      {!MOBILE && <label className="toggle">
        <input type="checkbox" checked={e.wake_word} onChange={(x) => set('wake_word', x.target.checked)} />
        Wake word ("Hey Archer") opens voice mode
      </label>}
      {e.wake_word && !MOBILE && (
        <>
          <PathField
            label="openWakeWord model"
            value={e.wake_word_model}
            onChange={(v) => set('wake_word_model', v)}
            placeholder="hey_archer.onnx"
            hint="Listens locally with Python 3 (python3 -m pip install openwakeword sounddevice). A custom model is needed for 'Hey Archer'; a stock phrase works meanwhile."
          />
          <label className="field">
            <span>Sensitivity threshold ({e.wake_word_threshold.toFixed(2)})</span>
            <input type="range" min={0.1} max={0.95} step={0.05} value={e.wake_word_threshold} onChange={(x) => set('wake_word_threshold', Number(x.target.value))} />
            <small>Raise it if the wake word fires on normal speech, lower it if it misses you.</small>
          </label>
        </>
      )}
    </div>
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
  if (state.kind === 'idle') return <span className="muted small-text">Checks the endpoint and lists its models.</span>
  if (state.kind === 'testing') return <span className="muted small-text">Contacting the server…</span>
  if (state.kind === 'error')
    return (
      <p className="status error" role="alert">
        <span className="status-dot offline" aria-hidden /> {state.message}
      </p>
    )
  const { models, model_found } = state.report
  const count = `${models.length} model${models.length === 1 ? '' : 's'}`
  if (model_found === false) {
    return (
      <p className="status warn" role="status">
        <span className="status-dot" aria-hidden /> Connected in {state.ms} ms, but “{model}” is not one of its {count}.
      </p>
    )
  }
  return (
    <p className="status ok" role="status">
      <span className="status-dot online" aria-hidden /> Connected in {state.ms} ms, {count}
      {model_found ? `, including ${model}` : ''}.
    </p>
  )
}
