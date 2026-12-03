import { useCallback, useEffect, useState } from 'react'
import * as api from './api.ts'
import Panel from './Panel.tsx'

const BLANK: api.Schedule = {
  id: 0,
  name: '',
  prompt: '',
  skill: null,
  spec: '',
  enabled: true,
  preapproved: [],
  notify: false,
  working_folder: null,
  next_run: null,
  last_run: null,
  last_status: null,
  last_conversation_id: null,
  created_at: 0,
}

const when = (ms: number) => new Date(ms).toLocaleString(undefined, { weekday: 'short', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' })

/** Create, edit, pause and run scheduled tasks. */
export default function Schedules(props: { onClose: () => void; onOpen: (conversationId: number) => void; folders: string[]; skills: string[] }) {
  const [tasks, setTasks] = useState<api.Schedule[] | null>(null)
  const [form, setForm] = useState<api.Schedule>(BLANK)
  const [error, setError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)

  const load = useCallback(() => {
    api.listSchedules().then(setTasks, (e) => setError(String(e)))
  }, [])
  useEffect(load, [load])

  // Poll while a run is in progress so its status settles on its own.
  const running = tasks?.some((t) => t.last_status === 'running') ?? false
  useEffect(() => {
    if (!running) return
    const t = setInterval(load, 3000)
    return () => clearInterval(t)
  }, [running, load])

  async function act(f: () => Promise<unknown>) {
    setError(null)
    try {
      await f()
    } catch (e) {
      setError(String(e))
    }
    load()
  }

  async function save() {
    setSaving(true)
    setError(null)
    try {
      await api.saveSchedule(form)
      setForm(BLANK)
      load()
    } catch (e) {
      setError(String(e))
    } finally {
      setSaving(false)
    }
  }

  const set = (patch: Partial<api.Schedule>) => setForm((f) => ({ ...f, ...patch }))

  return (
    <Panel title="Schedules" wide onClose={props.onClose}>
      <div className="panel-body">
        <p className="muted small-text">
          Tasks run while Archer is open, each in its own chat marked as scheduled. A run uses only tools that need no approval,
          unless you pre-approve more below. Runs missed while the app was closed run once at the next launch.
        </p>

        <section className="mem-group">
          <h3>Tasks</h3>
          {tasks?.length === 0 && <p className="muted small-text">No scheduled tasks yet.</p>}
          {tasks?.map((t) => (
            <TaskRow key={t.id} task={t} act={act} onEdit={() => setForm(t)} onOpen={props.onOpen} />
          ))}
        </section>

        <section className="mem-group">
          <h3>{form.id ? `Edit "${form.name}"` : 'New task'}</h3>
          <label className="field">
            <span>Name</span>
            <input value={form.name} onChange={(e) => set({ name: e.target.value })} placeholder="Morning briefing" />
          </label>
          <label className="field">
            <span>Schedule</span>
            <input value={form.spec} onChange={(e) => set({ spec: e.target.value })} placeholder="every weekday at 8am, or 0 8 * * 1-5" spellCheck={false} />
            <SpecPreview spec={form.spec} />
            <small>
              Phrases: every 15 minutes, every 2 hours, every day at 8am, every weekday at 8am, every weekend at 10am, every mon,
              wed and fri at noon, every month on the 1st at 9am. Or a five-field cron expression.
            </small>
          </label>
          <label className="field">
            <span>Prompt</span>
            <textarea
              className="code-input prose-input"
              rows={4}
              value={form.prompt}
              onChange={(e) => set({ prompt: e.target.value })}
              placeholder="What should happen on each run?"
            />
          </label>
          <div className="row">
            <label className="field" style={{ flex: 1 }}>
              <span>Skill</span>
              <select value={form.skill ?? ''} onChange={(e) => set({ skill: e.target.value || null })}>
                <option value="">No skill</option>
                {[...new Set([...props.skills, ...(form.skill ? [form.skill] : [])])].map((s) => (
                  <option key={s} value={s}>
                    {s}
                  </option>
                ))}
              </select>
            </label>
            <label className="field" style={{ flex: 1 }}>
              <span>Working folder</span>
              <select value={form.working_folder ?? ''} onChange={(e) => set({ working_folder: e.target.value || null })}>
                <option value="">No working folder</option>
                {props.folders.map((f) => (
                  <option key={f} value={f}>
                    {f}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <div className="field">
            <span>Pre-approved</span>
            {api.PREAPPROVABLE.map(([kind, label]) => (
              <label key={kind} className="toggle">
                <input
                  type="checkbox"
                  checked={form.preapproved.includes(kind)}
                  onChange={(e) =>
                    set({ preapproved: e.target.checked ? [...form.preapproved, kind] : form.preapproved.filter((k) => k !== kind) })
                  }
                />
                {label}
              </label>
            ))}
            <small>Normally a scheduled run is refused anything that needs approval. Tick only what this task truly needs.</small>
          </div>
          <label className="toggle">
            <input type="checkbox" checked={form.notify} onChange={(e) => set({ notify: e.target.checked })} />
            Show a notification when a run finishes
          </label>
          <label className="toggle">
            <input type="checkbox" checked={form.enabled} onChange={(e) => set({ enabled: e.target.checked })} />
            Enabled
          </label>
          <div className="row">
            <button className="btn primary" onClick={save} disabled={saving || !form.name.trim() || !form.spec.trim()}>
              {saving ? 'Saving…' : form.id ? 'Save changes' : 'Add task'}
            </button>
            {form.id !== 0 && (
              <button className="btn ghost" onClick={() => setForm(BLANK)}>
                Cancel
              </button>
            )}
          </div>
        </section>
        {error && <p className="status error flush">{error}</p>}
      </div>
    </Panel>
  )
}

function SpecPreview({ spec }: { spec: string }) {
  const [state, setState] = useState<{ next: number[] } | { error: string } | null>(null)
  useEffect(() => {
    if (!spec.trim()) return setState(null)
    const t = setTimeout(() => api.previewSchedule(spec).then((next) => setState({ next }), (e) => setState({ error: String(e) })), 250)
    return () => clearTimeout(t)
  }, [spec])
  if (!state) return null
  if ('error' in state) return <p className="status error flush small-text">Archer can't read that schedule yet ({state.error}). Try a phrase below.</p>
  return <small>Next: {state.next.map(when).join(', ')}</small>
}

function TaskRow(props: {
  task: api.Schedule
  act: (f: () => Promise<unknown>) => Promise<void>
  onEdit: () => void
  onOpen: (conversationId: number) => void
}) {
  const { task: t, act } = props
  const [confirming, setConfirming] = useState(false)
  useEffect(() => {
    if (!confirming) return
    const timer = setTimeout(() => setConfirming(false), 3000)
    return () => clearTimeout(timer)
  }, [confirming])
  const next = t.enabled && t.next_run ? `Next ${when(t.next_run)}` : 'Paused'
  return (
    <div className="mem-row" style={{ flexWrap: 'wrap' }}>
      <span className="mem-text">
        <strong>{t.name}</strong> <code className="mono">{t.spec}</code>
        <br />
        <span className="muted small-text">
          {next}
          {t.last_status && ` · last run: ${t.last_status}`}
        </span>
      </span>
      <button className="btn small-btn" onClick={() => act(() => api.runScheduleNow(t.id))}>
        Run now
      </button>
      <button className="btn ghost small-btn" onClick={() => act(() => api.saveSchedule({ ...t, enabled: !t.enabled }))}>
        {t.enabled ? 'Pause' : 'Resume'}
      </button>
      <button className="btn ghost small-btn" onClick={props.onEdit}>
        Edit
      </button>
      {t.last_conversation_id !== null && (
        <button className="btn ghost small-btn" onClick={() => props.onOpen(t.last_conversation_id!)}>
          Open last run
        </button>
      )}
      <button
        className={`btn small-btn ${confirming ? 'danger' : 'ghost'}`}
        onClick={() => (confirming ? act(() => api.deleteSchedule(t.id)) : setConfirming(true))}
      >
        {confirming ? 'Confirm delete' : 'Delete'}
      </button>
    </div>
  )
}
