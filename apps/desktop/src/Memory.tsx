import { useCallback, useEffect, useMemo, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import * as api from './api.ts'
import Brain, { type BrainItem } from './Brain.tsx'
import { BookOpen, ChevronRight, Clock3, Inbox, Moon, Pin, Plus, RefreshCw, Search, SlidersHorizontal, ThumbsDown, ThumbsUp } from 'lucide-react'
import Panel, { CloseButton } from './Panel.tsx'
import * as library from './memoryApi.ts'
import { categories, type Draft, type Fact } from './memoryApi.ts'
import './memory.css'

type Act = (f: () => Promise<unknown>) => Promise<void>
/** Hover link between a list row and its neuron. */
type Link = { hover: string | null; setHover: (key: string | null) => void }

const DREAM_GROUPS: [api.DreamKind, string][] = [
  ['guess', 'Guesses about you'],
  ['idea', 'Project ideas'],
  ['interest', 'Might interest you'],
]
const rowId = (key: string) => `brain-${key}`

const views = ['Library', 'Recently learned', 'Needs review', 'History', 'Dreams', 'Learning'] as const
type View = typeof views[number] | typeof categories[number]
const stamp = (time: number) => new Date(time).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' })
const folderName = (scope: string | null) => scope?.split(/[\\/]/).filter(Boolean).at(-1) || 'Personal'
const current = (m: Fact) => m.status === 'active' && !m.superseded_by
const pageSize = 50
const layers = {
  episodic: 'Episodic',
  semantic: 'Semantic',
  procedural: 'Procedural',
} as const

export default function Memory({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  const [memories, setMemories] = useState<Fact[] | null>(null)
  const [dreams, setDreams] = useState<Awaited<ReturnType<typeof api.listDreams>> | null>(null)
  const [view, setView] = useState<View>('Library')
  const [search, setSearch] = useState('')
  const [scope, setScope] = useState('*')
  const [layer, setLayer] = useState('*')
  const [status, setStatus] = useState<library.LearningStatus | null>(null)
  const [selection, select] = useState<number | 'new' | null>(null)
  const [limit, setLimit] = useState(pageSize)
  const [conversations, setConversations] = useState<api.Conversation[]>([])
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [note, setNote] = useState<string | null>(null)
  const [dreaming, setDreaming] = useState(false)
  const [hover, setHover] = useState<string | null>(null)

  const load = useCallback(() => {
    library.list().then(setMemories, (e) => setError(String(e)))
    library.learningStatus().then(setStatus, (e) => setError(String(e)))
    api.listDreams().then(setDreams, (e) => setError(String(e)))
  }, [])
  useEffect(() => {
    const stop = listen('memory-updated', load).catch((e) => setError(String(e)))
    load()
    api.listConversations().then(setConversations, (e) => setError(String(e)))
    return () => { void stop.then((unlisten) => unlisten?.()) }
  }, [load])

  const act: Act = async (f) => {
    setError(null)
    setBusy(true)
    try {
      await f()
      load()
      onChange()
    } catch (e) {
      setError(String(e))
    } finally {
      setBusy(false)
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

  const { active, pending, past, folders } = useMemo(() => ({
    active: memories?.filter(current) ?? [],
    pending: memories?.filter((m) => m.status === 'pending') ?? [],
    past: memories?.filter((m) => m.superseded_by != null) ?? [],
    folders: [...new Set([...(memories ?? []).map((m) => m.scope), ...conversations.map((c) => c.working_folder)].filter((f): f is string => !!f))].sort(),
  }), [memories, conversations])
  const matches = useMemo(() => {
    const terms = search.trim().toLowerCase().split(/\s+/)
    const pool = view === 'Needs review' ? pending : view === 'History' ? past : active
    const inCategory = categories.some((c) => c === view)
    return pool.filter((m) => {
      if (scope !== '*' && scope !== (m.scope ?? '')) return false
      if (layer !== '*' && m.layer !== layer) return false
      if (inCategory && m.category !== view) return false
      if (!terms[0]) return true
      const text = [m.content, m.category, ...m.tags, ...m.entities, m.subject, m.predicate, m.value, m.scope].join(' ').toLowerCase()
      return terms.every((term) => text.includes(term))
    }).sort((a, b) => view === 'Recently learned'
      ? b.created_at - a.created_at
      : Number(b.pinned) - Number(a.pinned) || b.confirmed_at - a.confirmed_at || b.created_at - a.created_at)
  }, [view, scope, layer, search, pending, past, active])

  function navigate(next: View) {
    setView(next)
    setSearch('')
    setScope('*')
    setLayer('*')
    setLimit(pageSize)
    select(null)
    setError(null)
  }
  function inspect(m: Fact) {
    navigate(m.superseded_by ? 'History' : m.status === 'pending' ? 'Needs review' : 'Library')
    select(m.id)
  }
  const selected = memories?.find((m) => m.id === selection)
  const editor = selection === 'new' || !!selected
  const categoryCounts = useMemo(() => {
    const totals = new Map<string, number>()
    for (const m of active) totals.set(m.category, (totals.get(m.category) ?? 0) + 1)
    return totals
  }, [active])
  const counts = [active.length, null, pending.length, past.length, null, null]
  const icons = [BookOpen, Clock3, Inbox, Clock3, Moon, SlidersHorizontal]
  const shown = dreams?.dreams.filter((d) => d.status === 'new' || d.status === 'kept') ?? []
  const fresh = shown.filter((d) => d.status === 'new').length
  const min = dreams?.min_memories ?? 10
  const personal = useMemo(() => active.filter((m) => !m.scope), [active])
  const asleep = personal.length < min

  const items = useMemo<BrainItem[]>(
    () => [
      ...(dreams?.dreams ?? [])
        .filter((d) => d.status === 'new' || d.status === 'kept')
        .map((d) => ({ key: `d${d.id}`, text: d.content, lit: d.status === 'new', side: 'L' as const })),
      ...personal.slice(0, 60).map((m) => ({ key: `m${m.id}`, text: m.content, lit: m.pinned, side: 'R' as const })),
    ],
    [personal, dreams],
  )

  const link: Link = { hover, setHover }
  const pick = (key: string) => document.getElementById(rowId(key))?.scrollIntoView({ block: 'nearest', behavior: 'smooth' })

  const lastDream = dreams?.last_dream
    ? new Date(dreams.last_dream).toLocaleString(undefined, { weekday: 'short', hour: 'numeric', minute: '2-digit' })
    : null

  return (
    <Panel title="Memory" onClose={onClose} wide bare className="memory-panel">
      <header className="panel-head ml-head">
        <h2>Memory</h2>
        <div className="row">
          <button className="icon-btn small" aria-label="Refresh memories" title="Refresh memories" onClick={() => { setError(null); load() }}><RefreshCw size={14} /></button>
          <button className="btn small-btn primary" onClick={() => {
            if (['Dreams', 'Learning', 'History', 'Needs review'].includes(view)) navigate('Library')
            select('new')
          }}><Plus size={14} /> Add memory</button>
          <CloseButton label="Memory" onClose={onClose} />
        </div>
      </header>
      {error && <p className="ml-error" role="alert">{error}</p>}
      <div className="ml-layout">
        <nav className="ml-nav" aria-label="Memory views">
          {views.map((name, index) => {
            const Icon = icons[index]
            return <button key={name} className="rail-item" aria-current={name === view ? 'page' : undefined} onClick={() => navigate(name)}>
              <Icon size={15} strokeWidth={1.5} />{name}<span>{counts[index] ?? (name === 'Dreams' && fresh ? fresh : '')}</span>
            </button>
          })}
          <h3>Categories</h3>
          {categories.map((name) => <button key={name} className="rail-item" aria-current={name === view ? 'page' : undefined} onClick={() => navigate(name)}>
            {name}<span>{categoryCounts.get(name) ?? 0}</span>
          </button>)}
        </nav>
        {view === 'Learning' ? <Learning status={status} conversations={conversations} act={act} busy={busy} /> : view === 'Dreams' ? (
          <div className="panel-body brain">
            <div className="brain-half">
              <h3 className="brain-title">Dreams</h3>
              <p className="muted small-text">
                Archer looks for ideas and connections in your personal memories overnight. Project memories stay separate. Confirmed guesses become memories.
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
                <p className="muted small-text">{asleep ? `No dreams yet. ${min - personal.length} more memories to go.` : 'No dreams yet.'}</p>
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
                label={`Brain with ${personal.length} memories on the right and ${shown.length} dreams on the left`}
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
                    <button className="btn small-btn brain-dream" onClick={dreamNow} disabled={dreaming || personal.length === 0}>
                      {dreaming ? 'Dreaming…' : 'Dream now'}
                    </button>
                  </>
                }
                right={
                  <>
                    <span className="brain-kicker">Right brain</span>
                    <span className="brain-count">{personal.length}</span>
                    <span className="brain-what">{personal.length === 1 ? 'memory' : 'memories'}</span>
                    <span className="brain-sub">Personal memories</span>
                  </>
                }
              />
              {asleep && (
                <div className="brain-progress" aria-label={`${personal.length} of ${min} memories before the first dream`}>
                  <span style={{ width: `${(personal.length / min) * 100}%` }} />
                </div>
              )}
            </div>

            <div className="brain-half">
              <h3 className="brain-title">Recent personal memories</h3>
              {personal.slice(0, 60).map((m) => (
                <button key={m.id} {...linked(`m${m.id}`, link, 'mem-row')} onClick={() => inspect(m)}>{m.content}</button>
              ))}
              {!personal.length && <p className="muted small-text">Add your first memory to get started.</p>}
            </div>
          </div>
        ) : (
          <div className={`ml-content ${editor ? 'with-detail' : ''}`}>
            <section className="ml-list">
              <div className="ml-toolbar">
                <h3>{view} <small>{matches.length}</small></h3>
                <div className="ml-filters">
                  <label className="ml-search"><Search size={15} /><input className="text-input" type="search" aria-label="Search memories"
                    placeholder="Search memories, people, tags…" value={search} onChange={(e) => { setSearch(e.target.value); select(null); setLimit(pageSize) }} /></label>
                  <select className="text-input" aria-label="Filter by memory layer" value={layer} onChange={(e) => { setLayer(e.target.value); select(null); setLimit(pageSize) }}>
                    <option value="*">All layers</option>
                    {Object.entries(layers).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
                  </select>
                  <select className="text-input" aria-label="Filter by project" value={scope} onChange={(e) => { setScope(e.target.value); select(null); setLimit(pageSize) }}>
                    <option value="*">All projects</option><option value="">Personal</option>
                    {folders.map((folder) => <option key={folder} value={folder}>{folder}</option>)}
                  </select>
                </div>
                {view === 'Needs review' && <p className="muted small-text">These suggestions stay out of recall until you approve them.</p>}
                {view === 'History' && <p className="muted small-text">Earlier facts are available for historical questions.</p>}
              </div>
              <div className="ml-scroll" key={view + scope + layer + search}>
                {matches.slice(0, limit).map((m) => (
                  <button key={m.id} className="ml-entry" aria-pressed={selection === m.id} onClick={() => select(m.id)}>
                    <span className="ml-meta">{m.pinned && <Pin size={12} aria-label="Pinned" />}<b>{m.category}</b>
                      <span>{layers[m.layer]}</span>
                      <span title={m.scope ?? undefined}>{folderName(m.scope)}</span>
                      {m.replaces && m.status === 'pending' && <b>Correction</b>}
                      <time>{stamp(m.created_at)}</time></span>
                    <span className="ml-copy">{m.content}</span>
                    {!!m.tags.length && <span className="ml-tags">{m.tags.map((tag) => '#' + tag).join('  ')}</span>}
                  </button>
                ))}
                {!matches.length && <div className="ml-empty">
                  <BookOpen size={25} strokeWidth={1.25} />
                  <h4>{!memories ? 'Loading memories…' : search || scope !== '*' || layer !== '*' ? 'No matches' : view === 'Needs review' ? 'Nothing to review' : view === 'History' ? 'No previous versions' : 'No memories here yet'}</h4>
                  {memories && (search || scope !== '*' || layer !== '*' ? <button className="btn small-btn" onClick={() => navigate(view)}>Clear filters</button> :
                    view !== 'Needs review' && view !== 'History' && <p>Add a fact or preference, or tell Archer what to remember in a chat.</p>)}
                </div>}
                {matches.length > limit && <button className="btn ml-more" onClick={() => setLimit(limit + pageSize)}>Show more</button>}
              </div>
            </section>
            {editor && <Detail key={selection} fact={selected} facts={memories ?? []} folders={folders} busy={busy}
              category={categories.find((c) => c === view) ?? ''} scope={scope === '*' ? null : scope || null}
              act={act} inspect={inspect} close={() => select(null)} />}
          </div>
        )}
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

function Learning({ status, conversations, busy, act }: {
  status: library.LearningStatus | null
  conversations: api.Conversation[]
  busy: boolean
  act: Act
}) {
  const [scheduled, setScheduled] = useState(false)
  useEffect(() => { if (!status?.queued) setScheduled(false) }, [status?.queued])
  const [review, setReview] = useState<boolean | null>(null)
  const [chat, setChat] = useState('')
  const [result, setResult] = useState('')
  useEffect(() => {
    library.approvalOnly().then(setReview, (e) => setResult(String(e)))
  }, [])
  return (
    <section className="ml-learning">
      <h3>Learning</h3>
      <div className="ml-queue">
        <div role="status">
          <strong>{!status ? 'Checking queue…' : status.queued
            ? `${status.queued} ${status.queued === 1 ? 'message' : 'messages'} queued`
            : 'All caught up'}</strong>
          {status && <p className="muted small-text">
            {status.conversations} {status.conversations === 1 ? 'chat' : 'chats'} · {status.retrying} retrying
            {scheduled && status.queued > 0 && ' · Scheduled'}
          </p>}
        </div>
        <button className="btn small-btn" disabled={busy || !status?.queued} onClick={() => act(async () => {
          await library.consolidateNow()
          setScheduled(true)
        })}>Consolidate now</button>
      </div>
      <p className="muted">Archer prioritizes explicit requests to remember something and corrections.
        It processes other messages in batches after 10 meaningful turns or 15 minutes of inactivity.
        Consolidate now schedules eligible messages for the next available run.</p>
      <h4>What Archer learns</h4>
      <dl className="ml-layers">
        <dt>Episodic</dt><dd>Review summaries of what happened in Needs review.</dd>
        <dt>Semantic</dt><dd>Lasting facts, preferences and decisions.</dd>
        <dt>Procedural</dt><dd>Workflows that succeed repeatedly.</dd>
      </dl>
      <p className="muted small-text">Temporary chats skip long-term recall and learning.</p>
      <label className="toggle">
        <input type="checkbox" checked={review ?? false} disabled={busy || review === null} onChange={(e) => {
          const checked = e.target.checked
          void act(async () => { await library.setApprovalOnly(checked); setReview(checked) })
        }} />
        Review every suggested memory before saving
      </label>
      <p className="muted">When this is off, Archer can remember clear, lasting facts from your messages automatically.
        You can check uncertain suggestions in Needs review.</p>
      <h4>Learn from a previous chat</h4>
      <p className="muted">Archer sends your messages from the selected chat to the configured model. Check new suggestions in Needs review.</p>
      <label className="field">
        <span>Conversation</span>
        <select value={chat} disabled={busy} onChange={(e) => { setChat(e.target.value); setResult('') }}>
          <option value="">Select a chat…</option>
          {conversations.filter((c) => c.kind === 'chat').map((c) => (
            <option key={c.id} value={c.id}>{c.title} · {stamp(c.updated_at)}</option>
          ))}
        </select>
      </label>
      <div className="row">
        <button className="btn" disabled={!chat || busy} onClick={() => act(async () => {
          setResult('')
          const n = await library.importChat(Number(chat))
          setResult(n ? `Processed ${n} ${n === 1 ? 'memory' : 'memories'}.` : 'No new memories found.')
        })}>{busy && chat ? 'Working…' : 'Import memories'}</button>
        <span role="status">{result}</span>
      </div>
    </section>
  )
}

type DetailProps = {
  fact?: Fact
  facts: Fact[]
  folders: string[]
  category: string
  scope: string | null
  busy: boolean
  act: Act
  inspect: (m: Fact) => void
  close: () => void
}
const split = (text: string) => [...new Set(text.split(',').map((s) => s.trim()).filter(Boolean))]

function Detail({ fact, facts, category, scope, folders, busy, act, inspect, close }: DetailProps) {
  const [editing, setEditing] = useState(!fact)
  const [forget, setForget] = useState(false)
  const [merge, setMerge] = useState('')
  const [find, setFind] = useState('')
  const [source, setSource] = useState<string | null>(null)
  const [history, setHistory] = useState<string[]>([])
  const [error, setError] = useState('')
  useEffect(() => {
    if (!fact) return
    let alive = true
    Promise.all([library.source(fact.id), library.history(fact.id)]).then(([excerpt, revisions]) => {
      if (alive) { setSource(excerpt); setHistory(revisions) }
    }, (e) => { if (alive) setError(String(e)) })
    return () => { alive = false }
  }, [fact])
  const pending = fact?.status === 'pending'
  const previous = facts.find((m) => m.id === fact?.replaces)
  const next = facts.find((m) => m.id === fact?.superseded_by)
  const others = useMemo(() => fact ? facts.filter((m) => m.id !== fact.id && m.scope === fact.scope && current(m)) : [], [fact, facts])
  const related = fact ? others.filter((m) => m.entities.some((entity) => fact.entities.includes(entity)) ||
    m.tags.some((tag) => fact.tags.includes(tag)) || (fact.subject && m.subject === fact.subject)).slice(0, 5) : []
  const candidates = others.filter((m) => m.content.toLowerCase().includes(find.toLowerCase())).slice(0, 50)
  const target = candidates.find((m) => m.id === Number(merge))

  function save(draft: Draft, approve: boolean) {
    void act(async () => {
      await library.save(fact?.id ?? null, draft, approve)
      close()
    })
  }
  return (
    <aside className="ml-detail" aria-label="Memory details">
      <div className="ml-title">
        <h3>{!fact ? 'Add memory' : editing ? 'Edit memory' : pending ? 'Review suggestion' : next ? 'Previous version' : 'Memory details'}</h3>
        <CloseButton label="details" onClose={close} />
      </div>
      {editing || !fact ? (
        <form className="ml-fields" onSubmit={(e) => {
          e.preventDefault()
          const data = new FormData(e.currentTarget)
          const read = (key: string) => String(data.get(key) ?? '').trim()
          if (!read('content')) {
            const input = e.currentTarget.querySelector('textarea')!
            input.setCustomValidity('Enter a memory.')
            input.reportValidity()
            return
          }
          save({
            content: read('content'), category: read('category'), scope: fact?.replaces ? fact.scope : read('scope') || null,
            tags: split(read('tags')), entities: split(read('entities')), pinned: data.has('pinned'),
            subject: read('subject'), predicate: read('predicate'), value: read('value'),
            source_message_id: fact?.source_message_id ?? null, replaces: fact?.replaces ?? null,
          }, !pending)
        }}>
          <label className="field"><span>Memory</span>
            <textarea name="content" className="code-input prose-input" defaultValue={fact?.content} onInput={(e) => e.currentTarget.setCustomValidity('')} required autoFocus rows={4} maxLength={500}
              placeholder="I prefer metric units." />
          </label>
          <label className="field"><span>Category</span>
            <select name="category" defaultValue={fact?.category ?? category}>
              <option value="">Choose automatically</option>
              {categories.map((c) => <option key={c}>{c}</option>)}
            </select>
          </label>
          <label className="field"><span>Available in</span>
            <select name="scope" disabled={!!fact?.replaces} defaultValue={fact ? fact.scope ?? '' : scope ?? ''}>
              <option value="">Personal · all chats</option>
              {folders.map((folder) => <option key={folder}>{folder}</option>)}
            </select>
          </label>
          <label className="field"><span>Tags</span><input name="tags" defaultValue={fact?.tags.join(', ')} placeholder="Separate with commas" /></label>
          <label className="field"><span>People, projects or tools</span><input name="entities" defaultValue={fact?.entities.join(', ')} placeholder="Archer, DGX Spark" /></label>
          <details open={!!fact?.subject}>
            <summary>Structured fact</summary>
            <label className="field"><span>Subject</span><input name="subject" defaultValue={fact?.subject} placeholder="DGX Spark" /></label>
            <label className="field"><span>Relationship</span><input name="predicate" defaultValue={fact?.predicate} placeholder="Hosts" /></label>
            <label className="field"><span>Value</span><input name="value" defaultValue={fact?.value} placeholder="Qwen" /></label>
          </details>
          <label className="toggle"><input type="checkbox" name="pinned" defaultChecked={fact?.pinned} />Pin this memory</label>
          <div className="row">
            <button className="btn primary" disabled={busy} type="submit">{pending ? 'Save suggestion' : 'Save memory'}</button>
            <button className="btn ghost" type="button" onClick={() => fact ? setEditing(false) : close()}>Cancel</button>
          </div>
        </form>
      ) : (
        <>
          <div className="ml-meta"><b>{fact.category}</b>{fact.pinned && <Pin size={13} />} {fact.scope ?? 'Personal'}</div>
          <p className="ml-fact">{fact.content}</p>
          {previous && <p className="muted">{pending ? 'Would replace' : 'Replaced'} “{previous.content}”</p>}
          {next && <button className="ml-link" onClick={() => inspect(next)}>Updated to “{next.content}” <ChevronRight size={14} /></button>}
          <div className="ml-actions">
            {pending && <button className="btn small-btn primary" disabled={busy} onClick={() => save(fact, true)}>Approve</button>}
            {!next && <button className="btn small-btn" disabled={busy} onClick={() => setEditing(true)}>Edit</button>}
            {!next && !pending && <button className="btn small-btn" disabled={busy} onClick={() => save({ ...fact, pinned: !fact.pinned }, true)}>{fact.pinned ? 'Unpin' : 'Pin'}</button>}
            <button className="btn small-btn ghost" onClick={() => setForget(true)}>{pending ? 'Dismiss' : 'Forget'}</button>
          </div>
          {forget && <div className="ml-confirm">
            <p>Remove this memory, its earlier versions and its saved details?</p>
            <div className="row"><button className="btn small-btn" disabled={busy} onClick={() => act(async () => { await api.deleteMemory(fact.id); close() })}>Remove</button>
              <button className="btn small-btn ghost" onClick={() => setForget(false)}>Cancel</button></div>
          </div>}
          <dl>
            <dt>Layer</dt><dd>{layers[fact.layer]}</dd>
            <dt>Strength</dt><dd className="ml-strength">
              <meter min={0} max={100} value={fact.strength} aria-label="Memory strength" />
              {Math.round(fact.strength)} / 100
            </dd>
            <dt>Created</dt><dd>{stamp(fact.created_at)}</dd>
            {!pending && !!fact.confirmed_at && <><dt>Last confirmed</dt><dd>{stamp(fact.confirmed_at)}</dd></>}
            {!!fact.evidence_count && <><dt>Evidence</dt><dd>{fact.evidence_count} {fact.evidence_count === 1 ? 'mention' : 'mentions'}</dd></>}
            {!!fact.tags.length && <><dt>Tags</dt><dd>{fact.tags.join(', ')}</dd></>}
            {!!fact.entities.length && <><dt>Entities</dt><dd>{fact.entities.join(', ')}</dd></>}
            {fact.subject && <><dt>Fact</dt><dd>{[fact.subject, fact.predicate, fact.value].filter(Boolean).join(' → ')}</dd></>}
          </dl>
          {current(fact) && <section className="ml-feedback">
            <h4>Was this memory useful?</h4>
            <div className="ml-actions" role="group" aria-label="Memory feedback">
              <button className="btn small-btn" aria-pressed={fact.rating === 1} disabled={busy}
                onClick={() => act(() => library.rate(fact.id, 1))}><ThumbsUp size={13} /> Useful</button>
              <button className="btn small-btn" aria-pressed={fact.rating === -1} disabled={busy}
                onClick={() => act(() => library.rate(fact.id, -1))}><ThumbsDown size={13} /> Not useful</button>
              {fact.rating !== 0 && <button className="btn small-btn ghost" disabled={busy} aria-label="Clear rating"
                onClick={() => act(() => library.rate(fact.id, 0))}>Clear</button>}
            </div>
          </section>}
          {error && <p role="alert">{error}</p>}
          {source && <section><h4>Source message</h4><blockquote>{source}</blockquote></section>}
          {!!history.length && <details><summary>Revision history ({history.length})</summary>{history.map((text, i) => <blockquote key={i}>{text}</blockquote>)}</details>}
          {!!related.length && <section><h4>Related memories</h4>{related.map((m) => (
            <button className="ml-link" key={m.id} onClick={() => inspect(m)}>{m.content}<ChevronRight size={14} /></button>
          ))}</section>}
          {current(fact) && !!others.length && <details>
            <summary>Merge a duplicate</summary>
            <p className="muted small-text">Keep this memory and remove the selected duplicate from the same scope.</p>
            <input className="text-input" type="search" value={find} aria-label="Find duplicate" placeholder="Find a duplicate…" onChange={(e) => { setFind(e.target.value); setMerge('') }} />
            <select className="text-input" aria-label="Duplicate memory" value={merge} onChange={(e) => setMerge(e.target.value)}>
              <option value="">Choose a duplicate…</option>
              {candidates.map((m) => <option key={m.id} value={m.id}>{m.content}</option>)}
            </select>
            {target && <blockquote>{target.content}</blockquote>}
            <button className="btn small-btn" disabled={busy || !target} onClick={() => target && act(async () => {
              await library.merge(fact.id, target.id)
              setMerge('')
              setFind('')
            })}>Merge into this memory</button>
          </details>}
        </>
      )}
    </aside>
  )
}
