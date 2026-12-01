import { useCallback, useEffect, useState } from 'react'
import * as api from './api.ts'
import Panel from './Panel.tsx'

/** Review suggested memories and edit the approved ones. */
export default function Memory({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  const [memories, setMemories] = useState<api.Memory[] | null>(null)
  const [draft, setDraft] = useState('')
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(() => {
    api.listMemories().then(setMemories, (e) => setError(String(e)))
  }, [])
  useEffect(load, [load])

  async function act(f: () => Promise<unknown>) {
    setError(null)
    try {
      await f()
      load()
      onChange()
    } catch (e) {
      setError(String(e))
    }
  }

  const pending = memories?.filter((m) => m.status === 'pending') ?? []
  const active = memories?.filter((m) => m.status === 'active') ?? []

  return (
    <Panel title="Memory" onClose={onClose}>
      <div className="panel-body">
        <p className="muted small-text">
          Approved memories are shared with the model in every chat. The model can suggest new ones, but nothing it suggests
          is used until you approve it.
        </p>

        {pending.length > 0 && (
          <section className="mem-group">
            <h3>Suggested</h3>
            {pending.map((m) => (
              <MemoryRow key={m.id} memory={m} act={act} />
            ))}
          </section>
        )}

        <section className="mem-group">
          <h3>Remembered</h3>
          {memories && active.length === 0 && <p className="muted small-text">Nothing yet.</p>}
          {active.map((m) => (
            <MemoryRow key={m.id} memory={m} act={act} />
          ))}
        </section>

        <form
          className="row"
          onSubmit={(e) => {
            e.preventDefault()
            if (draft.trim()) void act(() => api.addMemory(draft)).then(() => setDraft(''))
          }}
        >
          <input
            className="text-input"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            placeholder="Add something to remember, e.g. “I prefer metric units”"
            aria-label="New memory"
          />
          <button className="btn" type="submit" disabled={!draft.trim()}>
            Add
          </button>
        </form>
        {error && <p className="status error flush">{error}</p>}
      </div>
    </Panel>
  )
}

function MemoryRow({ memory: m, act }: { memory: api.Memory; act: (f: () => Promise<unknown>) => Promise<void> }) {
  const [editing, setEditing] = useState(false)
  const [text, setText] = useState(m.content)

  if (editing) {
    return (
      <form
        className="mem-row"
        onSubmit={(e) => {
          e.preventDefault()
          void act(() => api.updateMemory(m.id, text, m.status)).then(() => setEditing(false))
        }}
      >
        <input className="text-input" value={text} onChange={(e) => setText(e.target.value)} autoFocus aria-label="Edit memory" />
        <button className="btn small-btn" type="submit">
          Save
        </button>
        <button className="btn ghost small-btn" type="button" onClick={() => setEditing(false)}>
          Cancel
        </button>
      </form>
    )
  }
  return (
    <div className={`mem-row ${m.status}`}>
      <span className="mem-text">{m.content}</span>
      {m.status === 'pending' && (
        <button className="btn small-btn primary" onClick={() => act(() => api.updateMemory(m.id, m.content, 'active'))}>
          Approve
        </button>
      )}
      <button className="btn ghost small-btn" onClick={() => setEditing(true)}>
        Edit
      </button>
      <button className="btn ghost small-btn" onClick={() => act(() => api.deleteMemory(m.id))}>
        {m.status === 'pending' ? 'Dismiss' : 'Delete'}
      </button>
    </div>
  )
}
