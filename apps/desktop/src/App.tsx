import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { useCallback, useEffect, useState } from 'react'
import * as api from './api.ts'
import Chat from './Chat.tsx'
import Journal from './Journal.tsx'
import Memory from './Memory.tsx'
import { save as saveDialog } from '@tauri-apps/plugin-dialog'
import Panel from './Panel.tsx'
import PreviewPane from './PreviewPane.tsx'
import Schedules from './Schedules.tsx'
import Settings, { type SettingsView } from './Settings.tsx'
import Skills from './Skills.tsx'
import TerminalPane from './TerminalPane.tsx'
import { useWakeWord } from './voice.ts'

type PanelName = 'settings' | 'memory' | 'journal' | 'schedules' | 'skills' | 'export'

export default function App() {
  const [settings, setSettings] = useState<SettingsView | null>(null)
  const [conversations, setConversations] = useState<api.Conversation[]>([])
  // `key` remounts Chat only when the user switches; a chat that creates its
  // own conversation keeps streaming while `activeId` updates for the sidebar.
  // `folder` is the working folder for a new chat (`/clear` keeps the current one).
  const [view, setView] = useState<{ key: number; id: number | null; folder: string | null }>({ key: 0, id: null, folder: null })
  const [activeId, setActiveId] = useState<number | null>(null)
  const [panel, setPanel] = useState<PanelName | null>(null)
  const [pendingMemories, setPendingMemories] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [hits, setHits] = useState<api.SearchHit[] | null>(null)
  const [terminalOpen, setTerminalOpen] = useState(false)
  const [terminalUsed, setTerminalUsed] = useState(false)
  useEffect(() => {
    if (terminalOpen) setTerminalUsed(true)
  }, [terminalOpen])
  const [previewUrl, setPreviewUrl] = useState<string | null>(null)
  const [chatFolder, setChatFolder] = useState<string | null>(null)
  const [wakeCount, setWakeCount] = useState(0)
  const wake = useWakeWord(useCallback(() => setWakeCount((n) => n + 1), []))
  // Coding mode keeps the terminal pane beside the chat.
  const onCodingChange = useCallback((coding: boolean) => {
    if (coding) setTerminalOpen(true)
  }, [])
  const [skillNames, setSkillNames] = useState<string[]>([])
  const loadSkills = useCallback(() => {
    api.listSkills().then((s) => setSkillNames(s.filter((x) => x.enabled).map((x) => x.name)), () => {})
  }, [])
  useEffect(loadSkills, [loadSkills])

  // The model can open or close the preview at any time.
  useEffect(() => {
    api.previewCurrent().then(setPreviewUrl, () => {})
    const off = listen<string | null>('preview-changed', (e) => setPreviewUrl(e.payload))
    return () => void off.then((f) => f())
  }, [])

  useEffect(() => {
    const q = query.trim()
    if (!q) return setHits(null)
    const t = setTimeout(() => api.searchMessages(q).then(setHits, (e) => setError(String(e))), 200)
    return () => clearTimeout(t)
  }, [query])

  const refresh = useCallback(() => {
    api.listConversations().then(setConversations, (e) => setError(String(e)))
    api.listMemories().then((m) => setPendingMemories(m.filter((x) => x.status === 'pending').length), () => {})
  }, [])

  useEffect(() => {
    invoke<SettingsView>('get_settings').then(
      (s) => {
        setSettings(s)
        if (!s.model) setPanel('settings')
      },
      (e) => setError(String(e)),
    )
    refresh()
  }, [refresh])

  const open = useCallback((id: number | null, folder: string | null = null) => {
    setView((v) => ({ key: v.key + 1, id, folder }))
    setActiveId(id)
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey)) return
      if (e.key === 'n') {
        e.preventDefault()
        open(null)
      } else if (e.key === ',') {
        e.preventDefault()
        setPanel('settings')
      } else if (e.key === '`') {
        e.preventDefault()
        setTerminalOpen((t) => !t)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open])

  async function remove(id: number) {
    try {
      await api.deleteConversation(id)
      if (id === activeId) open(null)
      refresh()
    } catch (e) {
      setError(String(e))
    }
  }

  const closePanel = useCallback(() => setPanel(null), [])

  return (
    <div className={`app ${previewUrl ? 'with-preview' : ''}`}>
      <aside className="sidebar">
        <div className="sidebar-head" data-tauri-drag-region>
          <span className="brand">Archer</span>
        </div>
        <button className="btn new-chat" onClick={() => open(null)}>
          New chat
        </button>
        <div className="search">
          <input
            className="text-input"
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => e.key === 'Escape' && setQuery('')}
            placeholder="Search chats"
            aria-label="Search chats"
          />
        </div>
        <nav className="conversations" aria-label="Conversations">
          {hits?.length === 0 && <p className="muted small-text search-empty">No matches.</p>}
          {hits?.map((h) => (
            <button key={h.message_id} className="hit" onClick={() => open(h.conversation_id)}>
              <span className="hit-title">{h.conversation_title}</span>
              <span className="hit-snippet">
                <Snippet text={h.snippet} />
              </span>
            </button>
          ))}
          {!hits && conversations.map((c) => (
            <ConversationItem
              key={c.id}
              conversation={c}
              active={c.id === activeId}
              onOpen={() => open(c.id)}
              onDelete={() => remove(c.id)}
            />
          ))}
        </nav>
        <div className="sidebar-foot">
          {settings?.wake_word && (
            <div className={`wake-indicator small-text ${wake.listening ? 'on' : 'off'}`} role="status" title={wake.error ?? ''}>
              <span className="wake-dot" aria-hidden />
              {wake.listening ? 'Listening for the wake word' : wake.error ? 'Wake word stopped' : 'Starting wake word…'}
            </div>
          )}
          <button className="btn ghost nav-btn" onClick={() => setPanel('memory')}>
            Memory
            {pendingMemories > 0 && (
              <span className="badge" aria-label={`${pendingMemories} suggested`}>
                {pendingMemories}
              </span>
            )}
          </button>
          <button className="btn ghost nav-btn" onClick={() => setPanel('journal')}>
            Journal
          </button>
          <button className="btn ghost nav-btn" onClick={() => setPanel('schedules')}>
            Schedules
          </button>
          <button className="btn ghost nav-btn" onClick={() => setPanel('skills')}>
            Skills
          </button>
          <button className="btn ghost nav-btn" onClick={() => setPanel('export')}>
            Export
          </button>
          <button className="btn ghost nav-btn" onClick={() => setTerminalOpen((t) => !t)} aria-pressed={terminalOpen}>
            Terminal
          </button>
          <button className="btn ghost nav-btn" onClick={() => setPanel('settings')} disabled={!settings}>
            <GearIcon /> Settings
          </button>
        </div>
      </aside>

      <main className="main">
        {error && <p className="status error banner">{error}</p>}
        {settings && (
          <Chat
            key={view.key}
            initialId={view.id}
            initialFolder={view.id === null ? view.folder : (conversations.find((c) => c.id === view.id)?.working_folder ?? null)}
            folders={[...new Set([...settings.approved_folders, ...settings.writable_folders])]}
            model={settings.model}
            acceptsImages={settings.vision || settings.vision_base_url !== ''}
            onFolderChange={setChatFolder}
            onNewChat={(folder) => open(null, folder)}
            onModelChange={(model) => setSettings((s) => (s ? { ...s, model } : s))}
            conversation={view.id === null ? null : (conversations.find((c) => c.id === view.id) ?? null)}
            personas={settings.personas.map((p) => p.name)}
            defaultPersona={settings.default_persona}
            onOpenChat={(id) => {
              refresh()
              open(id)
            }}
            onCreated={(c) => {
              setActiveId(c.id)
              setConversations((cs) => [c, ...cs])
            }}
            onActivity={refresh}
            wakeCount={wakeCount}
            onCodingChange={onCodingChange}
            toolGroups={settings.tool_groups.filter(([id]) => settings.enabled_tools.includes(id))}
          />
        )}
        {/* Stays mounted once opened, so collapsing keeps hidden tabs and scrollback. */}
        {terminalUsed && (
          <div className="terminal-wrap" hidden={!terminalOpen}>
            <TerminalPane cwd={chatFolder} onCollapse={() => setTerminalOpen(false)} />
          </div>
        )}
      </main>
      {previewUrl && <PreviewPane url={previewUrl} />}

      {panel === 'settings' && settings && (
        <Settings
          initial={settings}
          onSaved={(s) => {
            setSettings(s)
            setPanel(null)
          }}
          onClose={closePanel}
        />
      )}
      {panel === 'memory' && <Memory onClose={closePanel} onChange={refresh} />}
      {panel === 'schedules' && settings && (
        <Schedules
          onClose={closePanel}
          folders={[...new Set([...settings.approved_folders, ...settings.writable_folders])]}
          skills={skillNames}
          onOpen={(id) => {
            setPanel(null)
            refresh()
            open(id)
          }}
        />
      )}
      {panel === 'skills' && <Skills onClose={closePanel} onChange={loadSkills} />}
      {panel === 'export' && <ExportPanel activeId={activeId} onClose={closePanel} />}
      {panel === 'journal' && (
        <Journal
          onClose={closePanel}
          onOpen={(id) => {
            setPanel(null)
            open(id)
          }}
        />
      )}
    </div>
  )
}

function ConversationItem(props: {
  conversation: api.Conversation
  active: boolean
  onOpen: () => void
  onDelete: () => void
}) {
  // Two-step delete: the native confirm() dialog is unreliable inside webviews.
  const [confirming, setConfirming] = useState(false)
  useEffect(() => {
    if (!confirming) return
    const t = setTimeout(() => setConfirming(false), 3000)
    return () => clearTimeout(t)
  }, [confirming])

  return (
    <div className={`conv ${props.active ? 'active' : ''}`}>
      <button className="conv-title" onClick={props.onOpen} title={props.conversation.title}>
        {props.conversation.kind !== 'chat' && (
          <span className="conv-kind">{props.conversation.kind === 'subagent' ? 'sub' : 'sched'}</span>
        )}
        {props.conversation.title}
      </button>
      <button
        className={`conv-delete ${confirming ? 'confirming' : ''}`}
        onClick={() => (confirming ? props.onDelete() : setConfirming(true))}
        aria-label={confirming ? 'Confirm delete' : `Delete ${props.conversation.title}`}
      >
        {confirming ? 'Delete' : '✕'}
      </button>
    </div>
  )
}

/** Export the open chat, or every chat, as Markdown or JSONL. */
function ExportPanel({ activeId, onClose }: { activeId: number | null; onClose: () => void }) {
  const [status, setStatus] = useState<{ ok: boolean; text: string } | null>(null)
  async function run(all: boolean, format: 'markdown' | 'jsonl') {
    setStatus(null)
    const ext = format === 'markdown' ? 'md' : 'jsonl'
    const path = await saveDialog({
      defaultPath: `${all ? 'archer-chats' : `archer-chat-${activeId}`}.${ext}`,
      filters: [{ name: format === 'markdown' ? 'Markdown' : 'JSON Lines', extensions: [ext] }],
    })
    if (!path) return
    try {
      const n = await api.exportChats(all ? null : activeId, format, path)
      setStatus({ ok: true, text: `Exported ${n} chat${n === 1 ? '' : 's'} to ${path}` })
    } catch (e) {
      setStatus({ ok: false, text: String(e) })
    }
  }
  return (
    <Panel title="Export chats" onClose={onClose}>
      <div className="panel-body">
        <p className="muted small-text">
          Markdown is for reading. JSONL has one message per line with its role, content, tool calls and tool results.
        </p>
        <div className="mem-group">
          <h3>This chat</h3>
          {activeId === null && <p className="muted small-text">Open a chat to export it.</p>}
          <div className="row">
            <button className="btn" disabled={activeId === null} onClick={() => void run(false, 'markdown')}>
              Markdown
            </button>
            <button className="btn" disabled={activeId === null} onClick={() => void run(false, 'jsonl')}>
              JSONL
            </button>
          </div>
        </div>
        <div className="mem-group">
          <h3>All chats</h3>
          <div className="row">
            <button className="btn" onClick={() => void run(true, 'markdown')}>
              Markdown
            </button>
            <button className="btn" onClick={() => void run(true, 'jsonl')}>
              JSONL
            </button>
          </div>
        </div>
        {status && <p className={`status flush ${status.ok ? 'ok' : 'error'}`}>{status.text}</p>}
      </div>
    </Panel>
  )
}

/** Renders FTS snippets, where matches are wrapped in [ and ]. */
function Snippet({ text }: { text: string }) {
  return text.split(/(\[[^\]]*\])/).map((part, i) =>
    part.startsWith('[') && part.endsWith(']') ? <mark key={i}>{part.slice(1, -1)}</mark> : part,
  )
}

function GearIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </svg>
  )
}
