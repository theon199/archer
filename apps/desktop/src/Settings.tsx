import { invoke } from '@tauri-apps/api/core'
import { open as pickFolder } from '@tauri-apps/plugin-dialog'
import { type FormEvent, useEffect, useState } from 'react'

export type SettingsView = {
  base_url: string
  model: string
  enabled_tools: string[]
  approved_folders: string[]
  has_api_key: boolean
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

export default function Settings({ initial, onSaved, onClose }: Props) {
  const [baseUrl, setBaseUrl] = useState(initial.base_url)
  const [model, setModel] = useState(initial.model)
  const [hasKey, setHasKey] = useState(initial.has_api_key)
  // null = leave the stored key alone; '' = remove it; text = replace it.
  const [apiKey, setApiKey] = useState<string | null>(null)
  const [enabledTools, setEnabledTools] = useState(initial.enabled_tools)
  const [folders, setFolders] = useState(initial.approved_folders)
  const [test, setTest] = useState<TestState>({ kind: 'idle' })
  const [saveError, setSaveError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])

  const input = () => ({ baseUrl, model, apiKey, enabledTools, folders })

  async function addFolder() {
    const picked = await pickFolder({ directory: true, multiple: false, title: 'Approve a folder for Archer to read' })
    if (typeof picked === 'string' && !folders.includes(picked)) setFolders([...folders, picked])
  }

  const toggleTool = (id: string, on: boolean) =>
    setEnabledTools(on ? [...enabledTools, id] : enabledTools.filter((t) => t !== id))

  async function runTest() {
    setTest({ kind: 'testing' })
    try {
      setTest({ kind: 'ok', report: await invoke<ConnectionReport>('test_connection', { input: toRust(input()) }) })
    } catch (e) {
      setTest({ kind: 'error', message: String(e) })
    }
  }

  async function save(e: FormEvent) {
    e.preventDefault()
    setSaving(true)
    setSaveError(null)
    try {
      const saved = await invoke<SettingsView>('save_settings', { input: toRust(input()) })
      setHasKey(saved.has_api_key)
      setApiKey(null)
      onSaved(saved)
    } catch (err) {
      setSaveError(String(err))
    } finally {
      setSaving(false)
    }
  }

  const models = test.kind === 'ok' ? test.report.models : []

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <form className="panel" onSubmit={save} aria-labelledby="settings-title">
        <header className="panel-head">
          <h2 id="settings-title">Settings</h2>
          <button type="button" className="icon-btn" onClick={onClose} aria-label="Close settings">
            ✕
          </button>
        </header>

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

          <label className="field">
            <span>API key</span>
            <div className="row">
              <input
                type="password"
                value={apiKey ?? ''}
                onChange={(e) => setApiKey(e.target.value)}
                placeholder={hasKey && apiKey === null ? 'Saved in system keychain' : 'Optional'}
                autoComplete="off"
              />
              {hasKey && apiKey === null && (
                <button type="button" className="btn ghost" onClick={() => setApiKey('')}>
                  Remove
                </button>
              )}
            </div>
            <small>
              {apiKey === '' && hasKey ? 'The saved key will be removed when you save.' : 'Stored in your OS keychain, never in a file.'}
            </small>
          </label>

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
    </div>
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

function toRust(i: { baseUrl: string; model: string; apiKey: string | null; enabledTools: string[]; folders: string[] }) {
  return { base_url: i.baseUrl, model: i.model, api_key: i.apiKey, enabled_tools: i.enabledTools, approved_folders: i.folders }
}
