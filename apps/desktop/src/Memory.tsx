import { useCallback, useEffect, useMemo, useState } from 'react'
import * as api from './api.ts'
import Brain, { type BrainItem } from './Brain.tsx'
import Panel from './Panel.tsx'

type Act = (f: () => Promise<unknown>) => Promise<void>
/** Hover link between a list row and its neuron. */
type Link = { hover: string | null; setHover: (key: string | null) => void }

const DREAM_GROUPS: [api.DreamKind, string][] = [
  ['guess', 'Guesses about you'],
  ['idea', 'Project ideas'],
  ['interest', 'Might interest you'],
]
const rowId = (key: string) => `brain-${key}`

/** The brain in the middle, dreams listed to its left and memories to its right. */
export default function Memory({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  const [memories, setMemories] = useState<api.Memory[] | null>(null)
  const [dreams, setDreams] = useState<Awaited<ReturnType<typeof api.listDreams>> | null>(null)
  const [draft, setDraft] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [note, setNote] = useState<string | null>(null)
  const [dreaming, setDreaming] = useState(false)
  const [hover, setHover] = useState<string | null>(null)

  const load = useCallback(() => {
    api.listMemories().then(setMemories, (e) => setError(String(e)))
    api.listDreams().then(setDreams, (e) => setError(String(e)))
  }, [])
  useEffect(load, [load])

  const act: Act = async (f) => {
    setError(null)
    try {
      await f()
      load()
      onChange()
    } catch (e) {
      setError(String(e))
    }
  }

  async function dreamNow() {
    setDreaming(true)
    setNote(null)
    // A local model answers in seconds; keep the dream visible long enough to read as one.
    const minimum = new Promise((r) => setTimeout(r, 1800))
    try {
      const [n] = await Promise.all([api.dreamNow(), minimum])
      setNote(n ? `Dreamt up ${n} new ${n === 1 ? 'thing' : 'things'}.` : 'Nothing new this time.')
      load()
      onChange()
    } catch (e) {
      setNote(String(e))
    } finally {
      setDreaming(false)
    }
  }

  const pending = memories?.filter((m) => m.status === 'pending') ?? []
  const active = memories?.filter((m) => m.status === 'active') ?? []
  const shown = dreams?.dreams.filter((d) => d.status === 'new' || d.status === 'kept') ?? []
  const fresh = shown.filter((d) => d.status === 'new').length
  const min = dreams?.min_memories ?? 10
  const asleep = active.length < min

  const items = useMemo<BrainItem[]>(
    () => [
      ...(dreams?.dreams ?? [])
        .filter((d) => d.status === 'new' || d.status === 'kept')
        .map((d) => ({ key: `d${d.id}`, text: d.content, lit: d.status === 'new', side: 'L' as const })),
      ...(memories ?? []).map((m) => ({ key: `m${m.id}`, text: m.content, lit: m.status === 'pending', side: 'R' as const })),
    ],
    [memories, dreams],
  )

  const link: Link = { hover, setHover }
  const pick = (key: string) => document.getElementById(rowId(key))?.scrollIntoView({ block: 'nearest', behavior: 'smooth' })

  const lastDream = dreams?.last_dream
    ? new Date(dreams.last_dream).toLocaleString(undefined, { weekday: 'short', hour: 'numeric', minute: '2-digit' })
    : null

  return (
    <Panel title="Memory" onClose={onClose} wide className="memory-panel">
      <div className="panel-body brain">
        <div className="brain-half">
          <h3 className="brain-title">Dreams</h3>
          <p className="muted small-text">
            Between 1 and 6am, while Archer is open and new memories have come in, the left brain dreams over what it knows and comes back
            with ideas and guesses. Confirmed guesses become memories.
          </p>
          {DREAM_GROUPS.map(([kind, label]) => {
            const group = shown.filter((d) => d.kind === kind)
            if (!group.length) return null
            return (
              <section className="mem-group" key={kind}>
                <h3>{label}</h3>
                {group.map((d) => (
                  <DreamRow key={d.id} dream={d} act={act} link={link} />
                ))}
              </section>
            )
          })}
          {dreams && shown.length === 0 && (
            <p className="muted small-text">{asleep ? `No dreams yet. ${min - active.length} more memories to go.` : 'No dreams yet.'}</p>
          )}
          {note && <p className="muted small-text">{note}</p>}
        </div>

        <div className="brain-center">
          <Brain
            items={items}
            asleep={asleep}
            dreaming={dreaming}
            hover={hover}
            onHover={setHover}
            onPick={pick}
            label={`Brain with ${active.length} memories on the right and ${shown.length} dreams on the left`}
            left={
              <>
                <span className="brain-kicker">Left brain</span>
                <span className="brain-count">{shown.length}</span>
                <span className="brain-what">{shown.length === 1 ? 'dream' : 'dreams'}</span>
                <span className="brain-sub">
                  {dreaming
                    ? 'Dreaming…'
                    : asleep
                      ? `Wakes at ${min} memories`
                      : fresh
                        ? `${fresh} waiting for you`
                        : lastDream
                          ? `Last dreamt ${lastDream}`
                          : 'Dreams tonight'}
                </span>
                <button className="btn small-btn brain-dream" onClick={dreamNow} disabled={dreaming || active.length === 0}>
                  {dreaming ? 'Dreaming…' : 'Dream now'}
                </button>
              </>
            }
            right={
              <>
                <span className="brain-kicker">Right brain</span>
                <span className="brain-count">{active.length}</span>
                <span className="brain-what">{active.length === 1 ? 'memory' : 'memories'}</span>
                <span className="brain-sub">{pending.length ? `${pending.length} suggested` : 'What Archer knows'}</span>
              </>
            }
          />
          {asleep && (
            <div className="brain-progress" aria-label={`${active.length} of ${min} memories before the first dream`}>
              <span style={{ width: `${(active.length / min) * 100}%` }} />
            </div>
          )}
        </div>

        <div className="brain-half">
          <h3 className="brain-title">Memories</h3>
          <p className="muted small-text">
            Approved memories are shared with the model in every chat. The model can suggest new ones, but nothing it suggests is used until
            you approve it.
          </p>

          {pending.length > 0 && (
            <section className="mem-group">
              <h3>Suggested</h3>
              {pending.map((m) => (
                <MemoryRow key={m.id} memory={m} act={act} link={link} />
              ))}
            </section>
          )}

          <section className="mem-group">
            <h3>Remembered</h3>
            {memories && active.length === 0 && <p className="muted small-text">Nothing yet.</p>}
            {active.map((m) => (
              <MemoryRow key={m.id} memory={m} act={act} link={link} />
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
      </div>
    </Panel>
  )
}

/** Row props that light up the matching neuron on hover. */
function linked(key: string, link: Link, base: string) {
  return {
    id: rowId(key),
    className: `${base} ${link.hover === key ? 'linked' : ''}`,
    onMouseEnter: () => link.setHover(key),
    onMouseLeave: () => link.setHover(null),
  }
}

/** Long text shows two lines; click to open the rest. */
function MemText({ text }: { text: string }) {
  const [open, setOpen] = useState(false)
  // ponytail: length guess, not a measured overflow check
  if (text.length <= 120) return <span className="mem-text">{text}</span>
  return (
    <button type="button" className={`mem-text mem-more ${open ? 'open' : ''}`} aria-expanded={open} onClick={() => setOpen(!open)}>
      {text}
    </button>
  )
}

function DreamRow({ dream: d, act, link }: { dream: api.Dream; act: Act; link: Link }) {
  const answer = (status: api.DreamStatus) => act(() => api.answerDream(d.id, status))
  return (
    <div {...linked(`d${d.id}`, link, `mem-row ${d.status === 'new' ? 'pending' : ''}`)}>
      <MemText text={d.content} />
      {d.kind === 'guess' ? (
        <>
          <button className="btn small-btn primary" onClick={() => answer('confirmed')}>
            That's me
          </button>
          <button className="btn ghost small-btn" onClick={() => answer('rejected')}>
            Not me
          </button>
        </>
      ) : (
        <>
          {d.status === 'new' && (
            <button className="btn small-btn" onClick={() => answer('kept')}>
              Keep
            </button>
          )}
          <button className="btn ghost small-btn" onClick={() => answer('dismissed')}>
            Dismiss
          </button>
        </>
      )}
    </div>
  )
}

function MemoryRow({ memory: m, act, link }: { memory: api.Memory; act: Act; link: Link }) {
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
    <div {...linked(`m${m.id}`, link, `mem-row ${m.status}`)}>
      <MemText text={m.content} />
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
