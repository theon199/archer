import { BookText, BowArrow, Brain, CalendarClock, Download, PanelLeft, Search, Settings as Gear, SquarePen, SquareTerminal, X } from 'lucide-react'
import { motion } from 'motion/react'
import { useEffect, useState, type ReactNode } from 'react'
import * as api from './api.ts'
import { MOBILE } from './platform.ts'
import { spring } from './prefs.ts'

export type PanelName = 'settings' | 'memory' | 'journal' | 'schedules' | 'skills' | 'export'
export type Connection = { state: 'checking' | 'online' | 'offline' | 'unset'; detail: string }

const ICON = { size: 16, strokeWidth: 1.5 }

/** The A.R.C.H.E.R. monogram: an A whose crossbar is a loosed arrow, after the deck logo. */
export function ArcherMark({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 32 32" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M6.5 27.5 C9 20 12 13 16 5.5 C18.5 12 21 19.5 23.5 27.5" strokeWidth={2} />
      <path d="M4 21.5 L28 9.5" strokeWidth={1.6} />
      <path d="M23.4 9.4 L28 9.5 L25.6 13.4" strokeWidth={1.6} />
      <path d="M3.3 20 L5.2 20.9 L4.8 22.8 M5.1 19.1 L7 20 L6.6 21.9" strokeWidth={1.3} />
    </svg>
  )
}

/** Today, Yesterday, Previous 7 Days, then Older, by last activity. */
export function groupByRecency(list: api.Conversation[], now = new Date()) {
  const day = 86_400_000
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
  const label = (t: number) => (t >= today ? 'Today' : t >= today - day ? 'Yesterday' : t >= today - 7 * day ? 'Previous 7 Days' : 'Older')
  const groups: [string, api.Conversation[]][] = []
  for (const c of list) {
    const l = label(c.updated_at)
    const g = groups.at(-1)
    if (g?.[0] === l) g[1].push(c)
    else groups.push([l, [c]])
  }
  return groups
}

export function SidebarToggle({ open, onToggle }: { open: boolean; onToggle: () => void }) {
  return (
    <button className="icon-btn" onClick={onToggle} aria-label={open ? 'Collapse sidebar' : 'Expand sidebar'} aria-expanded={open} title="Toggle sidebar (⌘B)">
      <PanelLeft {...ICON} />
    </button>
  )
}

export default function Sidebar(props: {
  open: boolean
  /** Slide over the chat instead of pushing it aside (narrow windows). */
  drawer?: boolean
  onToggle: () => void
  conversations: api.Conversation[]
  activeId: number | null
  /** Chats with a turn still running in the background. */
  runningIds: number[]
  onOpen: (id: number) => void
  onDelete: (id: number) => void
  onNewChat: () => void
  query: string
  onQuery: (q: string) => void
  hits: api.SearchHit[] | null
  pendingMemories: number
  onPanel: (p: PanelName) => void
  terminalOpen: boolean
  onTerminal: () => void
  connection: Connection
  model: string
  wake: { enabled: boolean; listening: boolean; error: string | null }
}) {
  const { hits, wake } = props
  return (
    <motion.aside
      className={`sidebar ${props.open ? '' : 'closed'} ${props.drawer ? 'drawer' : ''}`}
      initial={false}
      animate={props.drawer ? { x: props.open ? 0 : '-105%', width: 'auto' } : { x: 0, width: props.open ? 260 : 0 }}
      transition={spring}
      aria-hidden={!props.open}
      inert={!props.open}
    >
      <div className="sidebar-inner">
        <div className="sidebar-head" data-tauri-drag-region>
          <SidebarToggle open={props.open} onToggle={props.onToggle} />
          <span className="brand">
            <ArcherMark /> Archer
          </span>
        </div>
        <button className="new-chat" onClick={props.onNewChat}>
          <SquarePen size={15} strokeWidth={1.5} /> New chat <kbd className="kbd">⌘N</kbd>
        </button>
        <div className="search">
          <Search size={14} strokeWidth={1.5} />
          <input
            type="search"
            value={props.query}
            onChange={(e) => props.onQuery(e.target.value)}
            onKeyDown={(e) => e.key === 'Escape' && props.onQuery('')}
            placeholder="Search chats"
            aria-label="Search chats"
          />
        </div>

        <nav className="conversations" aria-label="Conversations">
          {hits?.length === 0 && <p className="muted small-text search-empty">No chats match.</p>}
          {hits?.map((h) => (
            <button key={h.message_id} className="hit" onClick={() => props.onOpen(h.conversation_id)}>
              <span className="hit-title">{h.conversation_title}</span>
              <span className="hit-snippet">
                <Snippet text={h.snippet} />
              </span>
            </button>
          ))}
          {!hits && props.conversations.length === 0 && <p className="muted small-text search-empty">Your chats will show up here. Nock your first one above.</p>}
          {!hits &&
            groupByRecency(props.conversations).map(([label, items]) => (
              <div key={label} role="group" aria-label={label} className="grid gap-px">
                <div className="conv-group">{label}</div>
                {items.map((c) => (
                  <ConversationItem
                    key={c.id}
                    conversation={c}
                    active={c.id === props.activeId}
                    running={props.runningIds.includes(c.id)}
                    onOpen={() => props.onOpen(c.id)}
                    onDelete={() => props.onDelete(c.id)}
                  />
                ))}
              </div>
            ))}
        </nav>

        <div className="sidebar-foot">
          {wake.enabled && (
            <div className={`wake-indicator small-text ${wake.listening ? 'on' : 'off'}`} role="status" title={wake.error ?? ''}>
              <span className="wake-dot" aria-hidden />
              {wake.listening ? 'Listening for the wake word' : wake.error ? 'Wake word stopped' : 'Starting wake word…'}
            </div>
          )}
          <div className="workspace-row">
            <WorkspaceButton label="Memory" onClick={() => props.onPanel('memory')}>
              <Brain {...ICON} />
              {props.pendingMemories > 0 && (
                <span className="badge" aria-label={`${props.pendingMemories} suggested`}>
                  {props.pendingMemories}
                </span>
              )}
            </WorkspaceButton>
            <WorkspaceButton label="Journal" onClick={() => props.onPanel('journal')}>
              <BookText {...ICON} />
            </WorkspaceButton>
            <WorkspaceButton label="Schedules" onClick={() => props.onPanel('schedules')}>
              <CalendarClock {...ICON} />
            </WorkspaceButton>
            <WorkspaceButton label="Quiver (skills)" onClick={() => props.onPanel('skills')}>
              <BowArrow {...ICON} />
            </WorkspaceButton>
            <WorkspaceButton label="Export chats" onClick={() => props.onPanel('export')}>
              <Download {...ICON} />
            </WorkspaceButton>
            {!MOBILE && <WorkspaceButton label="Terminal (⌃`)" onClick={props.onTerminal} pressed={props.terminalOpen}>
              <SquareTerminal {...ICON} />
            </WorkspaceButton>}
          </div>
          <div className="foot-row">
            <button className="conn-pill" onClick={() => props.onPanel('settings')} title={props.connection.detail}>
              <span className={`status-dot ${props.connection.state}`} aria-hidden />
              <span>{props.model || 'No model set'}</span>
            </button>
            <button className="icon-btn" onClick={() => props.onPanel('settings')} aria-label="Settings" title="Settings (⌘,)">
              <Gear {...ICON} />
            </button>
          </div>
        </div>
      </div>
    </motion.aside>
  )
}

function WorkspaceButton(props: { label: string; onClick: () => void; pressed?: boolean; children: ReactNode }) {
  return (
    <button className="icon-btn" onClick={props.onClick} aria-label={props.label} title={props.label} aria-pressed={props.pressed}>
      {props.children}
    </button>
  )
}

function ConversationItem(props: { conversation: api.Conversation; active: boolean; running: boolean; onOpen: () => void; onDelete: () => void }) {
  // Two-step delete: the native confirm() dialog is unreliable inside webviews.
  const [confirming, setConfirming] = useState(false)
  useEffect(() => {
    if (!confirming) return
    const t = setTimeout(() => setConfirming(false), 3000)
    return () => clearTimeout(t)
  }, [confirming])

  return (
    <div className={`conv ${props.active ? 'active' : ''}`}>
      <button className="conv-title" onClick={props.onOpen} title={props.conversation.title} aria-current={props.active ? 'page' : undefined}>
        {props.conversation.kind !== 'chat' && <span className="conv-kind">{props.conversation.kind === 'subagent' ? 'sub' : 'sched'}</span>}
        {props.running && <span className="conv-running" role="status" aria-label="Running" title="Still working in the background" />}
        {props.conversation.title}
      </button>
      <button
        className={`conv-delete ${confirming ? 'confirming' : ''}`}
        onClick={() => (confirming ? props.onDelete() : setConfirming(true))}
        aria-label={confirming ? 'Confirm delete' : `Delete ${props.conversation.title}`}
      >
        {confirming ? 'Delete' : <X size={13} strokeWidth={1.5} />}
      </button>
    </div>
  )
}

/** Renders FTS snippets, where matches are wrapped in [ and ]. */
function Snippet({ text }: { text: string }) {
  return text.split(/(\[[^\]]*\])/).map((part, i) => (part.startsWith('[') && part.endsWith(']') ? <mark key={i}>{part.slice(1, -1)}</mark> : part))
}
