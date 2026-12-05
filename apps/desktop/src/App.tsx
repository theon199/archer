import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { save as saveDialog } from '@tauri-apps/plugin-dialog'
import { relaunch } from '@tauri-apps/plugin-process'
import { check, type Update } from '@tauri-apps/plugin-updater'
import { AnimatePresence } from 'motion/react'
import { useCallback, useEffect, useRef, useState } from 'react'
import * as api from './api.ts'
import Chat from './Chat.tsx'
import CommandPalette from './CommandPalette.tsx'
import Journal from './Journal.tsx'
import Memory from './Memory.tsx'
import Panel from './Panel.tsx'
import { MOBILE, useNarrow } from './platform.ts'
import { loadPrefs, savePrefs, type Prefs } from './prefs.ts'
import PreviewPane from './PreviewPane.tsx'
import Schedules from './Schedules.tsx'
import Settings, { type SettingsTab, type SettingsView } from './Settings.tsx'
import Sidebar, { SidebarToggle, type Connection, type PanelName } from './Sidebar.tsx'
import Skills from './Skills.tsx'
import TerminalPane from './TerminalPane.tsx'
import { useWakeWord } from './voice.ts'

export default function App() {
  const [settings, setSettings] = useState<SettingsView | null>(null)
  const [conversations, setConversations] = useState<api.Conversation[]>([])
  // One mounted Chat per view. Switching away unmounts a chat unless its turn is still running:
  // then it stays mounted but hidden, keeps streaming and shows its approvals when you come back.
  // `id` is what the chat opened with (null for a new one), `cid` the conversation it has now.
  // `folder` is the working folder for a new chat (`/clear` keeps the current one).
  const [tabs, setTabs] = useState<{ active: number; views: View[] }>({ active: 0, views: [{ key: 0, id: null, cid: null, folder: null, busy: false }] })
  const nextKey = useRef(1)
  const [activeId, setActiveId] = useState<number | null>(null)
  const [panel, setPanel] = useState<PanelName | null>(null)
  // Which Settings tab opens first; the folder menu jumps straight to Tools.
  const [settingsTab, setSettingsTab] = useState<SettingsTab>('connection')
  const [palette, setPalette] = useState<null | 'root' | 'models'>(null)
  const [prefs, setPrefsState] = useState<Prefs>(loadPrefs)
  const [sidebarOpen, setSidebarOpen] = useState(prefs.sidebarOpen)
  // A narrow window (a phone, the iPhone Duo folded) shows the sidebar as a drawer over the chat instead.
  const narrow = useNarrow()
  const [drawerOpen, setDrawerOpen] = useState(false)
  const sidebarShown = narrow ? drawerOpen : sidebarOpen
  const [connection, setConnection] = useState<Connection>({ state: 'checking', detail: 'Checking the endpoint…' })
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

  const setPrefs = (p: Prefs) => {
    setPrefsState(p)
    savePrefs(p)
  }
  useEffect(() => savePrefs(prefs), []) // applies the saved font size on start
  const toggleSidebar = useCallback(() => (narrow ? setDrawerOpen : setSidebarOpen)((o) => !o), [narrow])
  const showPanel = useCallback((p: PanelName | null) => {
    setDrawerOpen(false)
    setPanel(p)
  }, [])

  // The connection pill: a /models round trip on start, after saving settings, and every minute.
  const checkConnection = useCallback(() => {
    setConnection((c) => ({ ...c, state: c.state === 'online' ? 'online' : 'checking' }))
    const t0 = performance.now()
    api.listModels().then(
      (m) => setConnection({ state: 'online', detail: `Connected in ${Math.round(performance.now() - t0)} ms, ${m.length} models` }),
      (e) => setConnection({ state: 'offline', detail: `Not reachable: ${String(e)}` }),
    )
  }, [])
  const hasEndpoint = !!settings?.base_url
  useEffect(() => {
    if (!settings) return
    if (!hasEndpoint) return setConnection({ state: 'unset', detail: 'No endpoint set. Open Settings.' })
    checkConnection()
    const t = setInterval(checkConnection, 60_000)
    return () => clearInterval(t)
  }, [settings, hasEndpoint, checkConnection])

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
    // The badge counts suggested memories plus unanswered dreams.
    Promise.all([api.listMemories(), api.listDreams()]).then(
      ([m, d]) => setPendingMemories(m.filter((x) => x.status === 'pending').length + d.dreams.filter((x) => x.status === 'new').length),
      () => {},
    )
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
    setTabs((t) => {
      const running = t.views.filter((v) => v.busy)
      const existing = id === null ? undefined : running.find((v) => v.cid === id)
      if (existing) return { active: existing.key, views: running }
      const key = nextKey.current++
      return { active: key, views: [...running, { key, id, cid: id, folder, busy: false }] }
    })
    setActiveId(id)
    setDrawerOpen(false)
  }, [])

  // Stable per view, so a streaming chat's effect doesn't re-fire every frame.
  const busyHandlers = useRef(new Map<number, (busy: boolean) => void>())
  const onBusy = (key: number) => {
    let f = busyHandlers.current.get(key)
    if (!f) {
      f = (busy: boolean) =>
        setTabs((t) => {
          const v = t.views.find((x) => x.key === key)
          if (!v || v.busy === busy) return t
          // A background chat that finished is dropped; reopening it loads what it saved.
          if (!busy && key !== t.active) return { ...t, views: t.views.filter((x) => x.key !== key) }
          return { ...t, views: t.views.map((x) => (x.key === key ? { ...x, busy } : x)) }
        })
      busyHandlers.current.set(key, f)
    }
    return f
  }
  const runningIds = tabs.views.filter((v) => v.busy && v.cid !== null && v.key !== tabs.active).map((v) => v.cid!)

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey)) return
      const k = e.key.toLowerCase()
      if (k === 'k') {
        e.preventDefault()
        setPalette((p) => (p ? null : 'root'))
      } else if (k === 'n') {
        e.preventDefault()
        open(null)
      } else if (k === 'b') {
        e.preventDefault()
        toggleSidebar()
      } else if (k === ',') {
        e.preventDefault()
        setPanel('settings')
      } else if (k === '`') {
        // macOS keeps ⌘` for switching windows, so this one only arrives as ⌃` there (shown as ⌃` in the UI).
        e.preventDefault()
        setTerminalOpen((t) => !t)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, toggleSidebar])

  async function remove(id: number) {
    try {
      await api.deleteConversation(id)
      setTabs((t) => ({ ...t, views: t.views.filter((v) => v.cid !== id) }))
      if (id === activeId) open(null)
      refresh()
    } catch (e) {
      setError(String(e))
    }
  }

  async function switchModel(model: string) {
    try {
      await api.setModel(model)
      setSettings((s) => (s ? { ...s, model } : s))
    } catch (e) {
      setError(String(e))
    }
  }

  const closePanel = useCallback(() => {
    setPanel(null)
    setSettingsTab('connection')
  }, [])
  const closePalette = useCallback(() => setPalette(null), [])
  const folders = settings ? [...new Set([...settings.approved_folders, ...settings.writable_folders])] : []

  return (
    <div className={`app ${sidebarShown ? '' : 'sidebar-collapsed'}`}>
      {narrow && drawerOpen && <div className="drawer-scrim" onClick={() => setDrawerOpen(false)} aria-hidden />}
      <Sidebar
        open={sidebarShown}
        drawer={narrow}
        onToggle={toggleSidebar}
        conversations={conversations}
        activeId={activeId}
        runningIds={runningIds}
        onOpen={(id) => open(id)}
        onDelete={(id) => void remove(id)}
        onNewChat={() => open(null)}
        query={query}
        onQuery={setQuery}
        hits={hits}
        pendingMemories={pendingMemories}
        onPanel={showPanel}
        terminalOpen={terminalOpen}
        onTerminal={() => setTerminalOpen((t) => !t)}
        connection={connection}
        model={settings?.model ?? ''}
        wake={{ enabled: !!settings?.wake_word, listening: wake.listening, error: wake.error }}
      />

      <main className="main">
        {!sidebarShown && (
          <div className="sidebar-toggle-float">
            <SidebarToggle open={false} onToggle={toggleSidebar} />
          </div>
        )}
        {error && <p className="status error banner">{error}</p>}
        {!MOBILE && <UpdateBanner />}
        {settings &&
          tabs.views.map((v) => (
            <Chat
              key={v.key}
              active={v.key === tabs.active}
              onBusyChange={onBusy(v.key)}
              tokenRate={prefs.tokenRate}
              initialId={v.id}
              initialFolder={v.id === null ? v.folder : (conversations.find((c) => c.id === v.id)?.working_folder ?? null)}
              folders={folders}
              model={settings.model}
              acceptsImages={settings.vision || settings.vision_base_url !== ''}
              onFolderChange={setChatFolder}
              onNewChat={(folder) => open(null, folder)}
              onModelChange={(model) => setSettings((s) => (s ? { ...s, model } : s))}
              onModelClick={() => setPalette('models')}
              conversation={v.id === null ? null : (conversations.find((c) => c.id === v.id) ?? null)}
              personas={settings.personas.map((p) => p.name)}
              defaultPersona={settings.default_persona}
              onOpenChat={(id) => {
                refresh()
                open(id)
              }}
              onCreated={(c) => {
                setTabs((t) => ({ ...t, views: t.views.map((x) => (x.key === v.key ? { ...x, cid: c.id } : x)) }))
                if (v.key === tabs.active) setActiveId(c.id)
                setConversations((cs) => [c, ...cs])
              }}
              onActivity={refresh}
              wakeCount={wakeCount}
              onCodingChange={onCodingChange}
              onAddFolder={() => {
                setSettingsTab('tools')
                setPanel('settings')
              }}
              toolGroups={settings.tool_groups.filter(([id]) => settings.enabled_tools.includes(id))}
              permissionMode={settings.permission_mode}
            />
          ))}
        {/* Stays mounted once opened, so collapsing keeps hidden tabs and scrollback. */}
        {terminalUsed && !MOBILE && (
          <div className="terminal-wrap" hidden={!terminalOpen}>
            <TerminalPane cwd={chatFolder} onCollapse={() => setTerminalOpen(false)} />
          </div>
        )}
      </main>
      {previewUrl && !MOBILE && <PreviewPane url={previewUrl} />}

      <AnimatePresence>
        {palette && (
          <CommandPalette
            key="palette"
            startOnModels={palette === 'models'}
            onClose={closePalette}
            onNewChat={() => open(null)}
            onPanel={showPanel}
            onToggleSidebar={toggleSidebar}
            onToggleTerminal={() => setTerminalOpen((t) => !t)}
            conversations={conversations}
            onOpenChat={(id) => open(id)}
            model={settings?.model ?? ''}
            onModel={(m) => void switchModel(m)}
          />
        )}
      </AnimatePresence>

      {panel === 'settings' && settings && (
        <Settings
          tab={settingsTab}
          initial={settings}
          prefs={prefs}
          onPrefs={(p) => {
            if (p.sidebarOpen !== prefs.sidebarOpen) setSidebarOpen(p.sidebarOpen)
            setPrefs(p)
          }}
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
          folders={folders}
          skills={skillNames}
          onOpen={(id) => {
            setPanel(null)
            refresh()
            open(id)
          }}
        />
      )}
      {panel === 'skills' && <Skills onClose={closePanel} onChange={loadSkills} />}
      {panel === 'export' && <ExportPanel activeId={activeId} title={conversations.find((c) => c.id === activeId)?.title ?? null} onClose={closePanel} />}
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

type View = { key: number; id: number | null; cid: number | null; folder: string | null; busy: boolean }

const slug = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 60)

/** Export the open chat, or every chat, as Markdown or JSONL. */
function ExportPanel({ activeId, title, onClose }: { activeId: number | null; title: string | null; onClose: () => void }) {
  const [status, setStatus] = useState<{ ok: boolean; text: string } | null>(null)
  async function run(all: boolean, format: 'markdown' | 'jsonl') {
    setStatus(null)
    const ext = format === 'markdown' ? 'md' : 'jsonl'
    const path = await saveDialog({
      // The chat's own title makes a findable file name; the id is only a fallback.
      defaultPath: `${all ? 'archer-chats' : slug(title ?? '') || `archer-chat-${activeId}`}.${ext}`,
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

// Checks GitHub Releases once at launch; offline or no release just means no banner.
function UpdateBanner() {
  const [update, setUpdate] = useState<Update | null>(null)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState<string | null>(null)
  useEffect(() => {
    check().then(setUpdate, () => {})
  }, [])
  if (!update) return null
  async function install() {
    setBusy(true)
    setFailed(null)
    try {
      await update!.downloadAndInstall()
      await relaunch()
    } catch (e) {
      setFailed(String(e))
      setBusy(false)
    }
  }
  return (
    <p className="status banner" role="status">
      Archer {update.version} is available.{' '}
      <button type="button" className="btn primary" disabled={busy} onClick={() => void install()}>
        {busy ? 'Updating…' : 'Update and restart'}
      </button>
      {failed && <span className="error"> {failed}</span>}
    </p>
  )
}
