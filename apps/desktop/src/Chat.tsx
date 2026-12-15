import { Brain, ArrowUp, Box, Camera, Check, ImagePlus, ChevronDown, ChevronRight, CircleSlash, Code, Copy, Folder, GitBranch, Info, Loader2, MessageSquare, RotateCcw, ShieldAlert, ShieldCheck, Square, UserRound, X } from 'lucide-react'
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react'
import { listen } from '@tauri-apps/api/event'
import './recall.css'
import * as api from './api.ts'
import Markdown from './Markdown.tsx'
import Panel from './Panel.tsx'
import { MOBILE } from './platform.ts'
import { ArcherMark } from './Sidebar.tsx'
import VoiceButton from './VoiceButton.tsx'
import { speakReply, voiceStatus } from './voice.ts'

type Props = {
  /** Conversation to open; null starts a new one. */
  initialId: number | null
  initialFolder: string | null
  /** Approved and writable folders, the choices for a working folder. */
  folders: string[]
  model: string
  /** Images can be sent: the model sees them, or a vision endpoint is set. */
  acceptsImages: boolean
  onCreated: (c: api.Conversation) => void
  onActivity: () => void
  /** The chat's working folder changed (new shells start there). */
  onFolderChange: (folder: string | null) => void
  /** `/new` and `/clear`: open a fresh chat, in `folder` when given. */
  onNewChat: (folder: string | null) => void
  /** `/model <name>` saved a new model. */
  onModelChange: (model: string) => void
  /** The composer's model badge was clicked (opens the model switcher). */
  onModelClick: () => void
  /** The opened conversation, when it already exists: kind and persona. */
  conversation: api.Conversation | null
  /** Persona names from Settings, and the default one ('' for none). */
  personas: string[]
  defaultPersona: string
  /** Opens another conversation, such as a subagent's own chat. */
  onOpenChat: (id: number) => void
  /** Goes up by one each time the wake word is heard. */
  wakeCount: number
  /** Coding mode turned on or off (the app shows the terminal pane). */
  onCodingChange: (coding: boolean) => void
  /** Tool groups enabled in Settings, with labels, for coding mode's extra tools. */
  toolGroups: [string, string][]
  /** Shown as a header chip when it skips approvals. */
  permissionMode: api.PermissionMode
  /** Opens Settings where folders are approved. */
  onAddFolder: () => void
  /** Show the live tokens-per-second reading. */
  tokenRate: boolean
  /** This chat is on screen; others stay mounted only while a turn runs. */
  active: boolean
  /** A turn started or ended, so the app keeps this chat mounted while it runs. */
  onBusyChange: (busy: boolean) => void
}

/** Groups coding mode always has; others can be added back per chat. */
const CODING_BASE = ['files', 'terminal']

/** Composer commands, shown in the `/` menu. */
const SLASH_COMMANDS: [string, string][] = [
  ['/rollback', 'Undo the file changes of the latest turn'],
  ['/diff', "Show the working folder's uncommitted changes"],
  ['/clear', 'Start a fresh chat in the same folder'],
  ['/new', 'Start a new chat'],
  ['/model', 'Switch the model'],
  ['/persona', "Switch this chat's persona"],
]

/** Live (unsaved) messages get negative ids until the turn ends. */
const isPending = (m: api.StoredMessage) => m.id < 0

/** Folds one agent event into the message list, mirroring how the backend saves it. */
function applyEvent(msgs: api.StoredMessage[], e: api.AgentEvent, nextId: () => number): api.StoredMessage[] {
  const last = msgs.at(-1)
  const openAssistant = last && isPending(last) && last.role === 'assistant' ? last : null
  const blank = (): api.StoredMessage => ({
    id: nextId(),
    role: 'assistant',
    content: '',
    reasoning: '',
    tool_calls: [],
    tool_call_id: null,
    images: [],
    created_at: Date.now(),
  })
  const withLast = (f: (m: api.StoredMessage) => api.StoredMessage) =>
    openAssistant ? [...msgs.slice(0, -1), f(openAssistant)] : [...msgs, f(blank())]

  switch (e.type) {
    case 'content':
      return withLast((m) => ({ ...m, content: m.content + e.text }))
    case 'reasoning':
      return withLast((m) => ({ ...m, reasoning: m.reasoning + e.text }))
    case 'tool_call':
      return withLast((m) => ({ ...m, tool_calls: [...m.tool_calls, e.call] }))
    case 'tool_result':
      return [...msgs, { ...blank(), role: 'tool', content: e.output, tool_call_id: e.id }]
    case 'notice':
      return msgs // shown above the composer
    default:
      return msgs // prompts and todos live outside the message list
  }
}

type Prompt =
  | { id: string; type: 'approval'; request: api.ApprovalRequest }
  | { id: string; type: 'question'; question: api.Question }

/** Removes every `@ref` word for `ref` (see `api.parseRefs`) from the draft. */
/** First arrows to loose on an empty chat; a click puts one in the composer to edit or send. */
const STARTERS = ['Set up my study session', 'What is on my calendar this week?', 'Search the web and brief me on today\'s news']

/** Sentinel option in the working folder menu; folders must be approved in Settings first. */
const ADD_FOLDER = '\u0000add-folder'

function removeRef(draft: string, ref: string) {
  return draft
    .split(/(\s+)/)
    .filter((w) => !(w.startsWith('@') && w.slice(1).replace(/[.,;:!?)]+$/, '') === ref))
    .join('')
    .replace(/[ \t]{2,}/g, ' ')
}

export default function Chat(props: Props) {
  const { initialId, initialFolder, folders, model, onCreated, onActivity, onFolderChange, onNewChat, onModelChange, onOpenChat } = props
  const kind = props.conversation?.kind ?? 'chat'
  // null = the default persona from Settings.
  const [persona, setPersonaState] = useState<string | null>(props.conversation?.persona ?? null)
  const savedPersona = props.conversation?.persona ?? null
  useEffect(() => setPersonaState(savedPersona), [savedPersona])
  const [conversationId, setConversationId] = useState(initialId)
  const [messages, setMessages] = useState<api.StoredMessage[]>([])
  const [requestId, setRequestId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  const [images, setImages] = useState<string[]>([])
  const [capturing, setCapturing] = useState(false)
  const scroller = useRef<HTMLDivElement>(null)
  const stickToBottom = useRef(true)
  const input = useRef<HTMLTextAreaElement>(null)
  const toolsMenu = useRef<HTMLDetailsElement>(null)
  const pendingIds = useRef(0)
  const [folder, setFolder] = useState(initialFolder)
  const [contextFiles, setContextFiles] = useState<string[]>([])
  const [todos, setTodos] = useState<api.TodoItem[]>([])
  const [prompts, setPrompts] = useState<Prompt[]>([])
  const [turns, setTurns] = useState<api.TurnSummary[]>([])
  const [git, setGit] = useState<api.GitSummary | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [diff, setDiff] = useState<string | null>(null)
  const [children, setChildren] = useState<api.Subagent[]>([])
  // For a subagent's own chat: its live status and prompts.
  const [self, setSelf] = useState<api.Subagent | null>(null)
  const selfRunning = self?.status === 'running'
  const [mode, setModeState] = useState<'chat' | 'coding'>(props.conversation?.mode ?? 'chat')
  const [extraGroups, setExtraGroups] = useState<string[]>(
    (props.conversation?.tool_groups ?? []).filter((g) => !CODING_BASE.includes(g)),
  )
  const coding = mode === 'coding'
  const [codingInfo, setCodingInfo] = useState<api.CodingStatus | null>(null)
  const [armed, setArmed] = useState(false)
  // The message being answered came from the mic, so the reply is spoken.
  const voiceTurn = useRef(false)
  const { onCodingChange, wakeCount, active, onBusyChange } = props
  // A draft gets an id during its first send. Only hydrate chats opened with an id.
  const openedId = useRef(initialId).current
  const [temporary, setTemporary] = useState<boolean | null>(initialId === null ? false : null)
  const [savingMemory, setSavingMemory] = useState(initialId !== null && kind === 'chat')
  const [preparing, setPreparing] = useState(false)
  const [usage, setUsage] = useState<api.MemoryUse[]>([])
  const [receipts, setReceipts] = useState<Record<number, string>>({})
  useEffect(() => {
    if (openedId === null || kind !== 'chat') {
      setSavingMemory(false)
      return
    }
    let live = true
    api.temporaryMemory(openedId).then(
      (value) => { if (live) setTemporary(value) },
      (e) => { if (live) setError(String(e)) },
    ).finally(() => { if (live) setSavingMemory(false) })
    return () => { live = false }
  }, [openedId, kind])
  useEffect(() => {
    if (!active || conversationId === null || requestId !== null) return
    let generation = 0
    const refresh = () => {
      const current = ++generation
      api.memoriesUsed(conversationId).then(
        (rows) => { if (generation === current) setUsage(rows) },
        () => { if (generation === current) setUsage([]) },
      )
      api.learningReceipts(conversationId).then(
        (rows) => { if (generation === current) setReceipts(rows) },
        () => { if (generation === current) setReceipts({}) },
      )
    }
    const stop = listen('memory-updated', refresh).catch(() => undefined)
    refresh()
    return () => { generation++; void stop.then((off) => off?.()) }
  }, [conversationId, requestId, active, temporary])
  const usedByMessage = useMemo(() => {
    const grouped = new Map<number, api.MemoryUse[]>()
    for (const row of usage) {
      const group = grouped.get(row.message_id) ?? []
      group.push(row)
      grouped.set(row.message_id, group)
    }
    return grouped
  }, [usage])

  async function toggleTemporary() {
    const next = !temporary
    setSavingMemory(true)
    try {
      if (conversationId !== null) await api.setTemporaryMemory(conversationId, next)
      setTemporary(next)
      setNotice(next ? 'Long-term memory is off for this chat. Chat history is still saved.' : 'Long-term memory is on for this chat.')
    } catch (e) {
      setError(String(e))
    } finally {
      setSavingMemory(false)
    }
  }

  const activeRef = useRef(active)
  activeRef.current = active
  useEffect(() => {
    if (active) onCodingChange(coding)
  }, [coding, active, onCodingChange])
  useEffect(() => {
    if (wakeCount > 0 && activeRef.current) setArmed(true)
  }, [wakeCount])
  // Tokens per second of the current (or last) turn; null until one streams.
  const [rate, setRate] = useState<number | null>(null)
  useEffect(() => {
    if (!coding) return setCodingInfo(null)
    api.codingStatus(folder).then(setCodingInfo, () => setCodingInfo(null))
  }, [coding, folder])

  const loadTurns = (id: number | null) => {
    if (id !== null) api.listCheckpoints(id).then(setTurns, () => {})
  }
  const loadGit = useCallback(() => {
    if (!folder) return setGit(null)
    api.gitSummary(folder).then(setGit, () => setGit(null))
  }, [folder])

  useEffect(() => {
    if (active) onFolderChange(folder)
  }, [folder, active, onFolderChange])
  useEffect(() => {
    loadGit()
    window.addEventListener('focus', loadGit)
    return () => window.removeEventListener('focus', loadGit)
  }, [loadGit])

  useEffect(() => {
    if (initialId === null) return
    api.getMessages(initialId).then(setMessages, (e) => setError(String(e)))
    api.getTodos(initialId).then(setTodos, () => {})
    loadTurns(initialId)
  }, [initialId])

  // Subagents this chat started: poll while any runs (or this chat's turn could start one).
  const anyChildRunning = children.some((c) => c.status === 'running')
  useEffect(() => {
    if (conversationId === null || kind !== 'chat') return
    const load = () => api.subagentList(conversationId).then(setChildren, () => {})
    load()
    if (!anyChildRunning && requestId === null) return
    const t = setInterval(load, 1500)
    return () => clearInterval(t)
  }, [conversationId, kind, anyChildRunning, requestId])

  // A subagent's own chat follows the agent running in the background.
  useEffect(() => {
    if (conversationId === null || kind !== 'subagent') return
    const load = () =>
      api.subagentStatus(conversationId).then((s) => {
        setSelf((prev) => {
          if (prev?.status === 'running' && s.status !== 'running') {
            api.getMessages(conversationId).then(setMessages, () => {})
            onActivity()
          }
          return s
        })
      }, () => {})
    load()
    if (!selfRunning) return
    const t = setInterval(load, 1500)
    return () => clearInterval(t)
  }, [conversationId, kind, selfRunning, onActivity])

  useEffect(() => {
    if (!folder) return setContextFiles([])
    api.contextFiles(folder).then(setContextFiles, () => setContextFiles([]))
  }, [folder])

  async function changeFolder(f: string | null) {
    setFolder(f)
    if (conversationId === null) return
    try {
      await api.setWorkingFolder(conversationId, f)
      onActivity()
    } catch (e) {
      setError(String(e))
    }
  }

  function answer(id: string, value: unknown) {
    setPrompts((p) => p.filter((x) => x.id !== id))
    setChildren((cs) => cs.map((c) => ({ ...c, prompts: c.prompts.filter((p) => p.id !== id) })))
    setSelf((s) => s && { ...s, prompts: s.prompts.filter((p) => p.id !== id) })
    api.respond(id, value).catch((e) => setError(String(e)))
  }

  useLayoutEffect(() => {
    const el = scroller.current
    if (el && stickToBottom.current) el.scrollTop = el.scrollHeight
  }, [messages, error])

  useLayoutEffect(() => {
    const el = input.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`
  }, [draft])

  // Results keyed by `${assistantMessageId}:${callId}`: pairs each result with
  // the latest call before it, so ids reused across turns can't cross over.
  const results = useMemo(() => {
    const map = new Map<string, api.StoredMessage>()
    const owner = new Map<string, number>()
    for (const m of messages) {
      if (m.role === 'assistant') for (const c of m.tool_calls) owner.set(c.id, m.id)
      else if (m.role === 'tool' && m.tool_call_id) {
        const o = owner.get(m.tool_call_id)
        if (o !== undefined) map.set(`${o}:${m.tool_call_id}`, m)
      }
    }
    return map
  }, [messages])

  async function runTurn(id: number, regenerate: boolean) {
    const rid = crypto.randomUUID()
    setRequestId(rid)
    setError(null)
    stickToBottom.current = true

    // Events arrive faster than frames; apply them in one render per frame.
    let queue: api.AgentEvent[] = []
    let frame = 0
    const nextId = () => --pendingIds.current
    // ponytail: one streamed delta ~ one token on OpenAI-style servers; switch to the API's usage
    // counts if a server batches deltas. Only gaps between deltas count, so tool runs don't drag it down.
    let prevAt = 0
    let gaps = 0
    let ms = 0
    let shown = 0
    setRate(null)
    const flush = () => {
      frame = 0
      const batch = queue
      queue = []
      setMessages((m) => batch.reduce((acc, e) => applyEvent(acc, e, nextId), m))
    }

    try {
      const result = await api.generate(rid, id, regenerate, (e) => {
        if (e.type === 'approval') return setPrompts((p) => [...p, { id: e.id, type: 'approval', request: e.request }])
        if (e.type === 'question') return setPrompts((p) => [...p, { id: e.id, type: 'question', question: e.question }])
        if (e.type === 'todo') return setTodos(e.items)
        if (e.type === 'notice') return setNotice(e.text)
        if (e.type === 'content' || e.type === 'reasoning') {
          const now = performance.now()
          if (prevAt) {
            gaps++
            ms += now - prevAt
          }
          prevAt = now
          if (ms > 0 && now - shown > 250) {
            shown = now
            setRate((gaps * 1000) / ms)
          }
        } else prevAt = 0 // a tool round: the next delta starts a new run
        queue.push(e)
        frame ||= requestAnimationFrame(flush)
      })
      cancelAnimationFrame(frame)
      if (ms > 0) setRate((gaps * 1000) / ms)
      // Swap the live copies for what was actually saved.
      setMessages((m) => [...m.filter((x) => !isPending(x)), ...result.messages])
      if (result.error) setError(result.error)
      if (voiceTurn.current) {
        voiceTurn.current = false
        const reply = result.messages.findLast((m) => m.role === 'assistant' && m.content)?.content
        if (reply && !result.stopped) {
          void speakReply(reply).then(() => voiceStatus()).then((s) => s.hands_free && setArmed(true), () => {})
        }
      }
    } catch (e) {
      cancelAnimationFrame(frame)
      setMessages((m) => m.filter((x) => !isPending(x)))
      setError(String(e))
      // regenerate() hid the old reply up front; a turn refused before it ran (say, coding mode with no folder)
      // leaves it saved, so show what the store really holds instead of an empty answer.
      if (regenerate) api.getMessages(id).then(setMessages, () => {})
    } finally {
      setRequestId(null)
      setPrompts([])
      onActivity()
      loadTurns(id)
      loadGit()
    }
  }

  async function rollback(turnId?: string) {
    if (conversationId === null) return setError('Nothing to roll back in a new chat.')
    setError(null)
    try {
      const files = await api.rollbackTurn(conversationId, turnId)
      setNotice(`Rolled back ${files.length} file${files.length === 1 ? '' : 's'}.`)
    } catch (e) {
      setError(String(e))
    }
    loadTurns(conversationId)
    loadGit()
  }

  /** Runs a composer command. Returns false when `text` is not one. */
  async function runCommand(text: string) {
    const [name, ...rest] = text.split(/\s+/)
    const arg = rest.join(' ').trim()
    switch (name) {
      case '/rollback':
        await rollback()
        break
      case '/diff':
        if (!folder) throw new Error('Choose a working folder first.')
        setDiff((await api.gitDiff(folder)) || '(no uncommitted changes)')
        break
      case '/clear':
        onNewChat(folder)
        break
      case '/new':
        onNewChat(null)
        break
      case '/model':
        if (!arg) throw new Error('Type /model and pick one from the list.')
        await api.setModel(arg)
        onModelChange(arg)
        setNotice(`Now using ${arg}.`)
        break
      case '/persona': {
        if (!arg) throw new Error(`Type /persona and a name: ${[...props.personas, 'default'].join(', ')}.`)
        const name = arg === 'default' ? null : props.personas.find((p) => p.toLowerCase() === arg.toLowerCase())
        if (name === undefined) throw new Error(`No persona named "${arg}".`)
        await changePersona(name)
        setNotice(name ? `Persona: ${name}.` : 'Back to the default persona.')
        break
      }
      default:
        return false
    }
    return true
  }

  async function changePersona(name: string | null) {
    setPersonaState(name)
    if (conversationId !== null) await api.setPersona(conversationId, name)
  }

  /** Reads pasted or dropped image files into data: URLs for the composer. */
  function addImageFiles(files: File[]) {
    const picked = files.filter((f) => f.type.startsWith('image/'))
    if (picked.length === 0) return false
    if (!props.acceptsImages) {
      setError('The current model is not marked as able to see images. Turn on "Model accepts images" or set a vision endpoint in Settings.')
      return true
    }
    for (const f of picked) {
      if (f.size > 20_000_000) {
        setError(`${f.name || 'Image'} is over 20 MB.`)
        continue
      }
      const reader = new FileReader()
      reader.onload = () => typeof reader.result === 'string' && setImages((list) => [...list, reader.result as string])
      reader.readAsDataURL(f)
    }
    return true
  }

  async function capture(window: boolean) {
    if (!props.acceptsImages) {
      setError('The current model is not marked as able to see images. Turn on "Model accepts images" or set a vision endpoint in Settings.')
      return
    }
    setCapturing(true)
    try {
      const url = await api.captureScreen(window)
      setImages((list) => [...list, url])
    } catch (e) {
      setError(String(e))
    } finally {
      setCapturing(false)
    }
  }

  async function changeMode(next: 'chat' | 'coding', extras = extraGroups) {
    setModeState(next)
    setExtraGroups(extras)
    if (conversationId === null) return
    try {
      await api.setMode(conversationId, next, extras)
      onActivity()
    } catch (e) {
      setError(String(e))
    }
  }

  async function send(spoken?: string) {
    const text = (spoken ?? draft).trim()
    if ((!text && images.length === 0) || requestId || selfRunning || savingMemory || preparing) return
    if (kind === 'chat' && temporary === null) return setError('Set the memory switch before sending.')
    voiceTurn.current = spoken !== undefined
    setError(null)
    setNotice(null)
    if (images.length > 0 && !props.acceptsImages) {
      return setError('The current model is not marked as able to see images, so nothing was sent. Turn on "Model accepts images" or set a vision endpoint in Settings, or remove the images.')
    }
    if (images.length > 0 && kind === 'subagent') {
      return setError('Images can only be sent in chats you started, not to a subagent.')
    }
    if (text.startsWith('/') && !text.includes('\n')) {
      try {
        if (await runCommand(text)) return setDraft('')
        // Unknown commands fall through as plain messages (a path like /etc/hosts, say).
      } catch (e) {
        return setError(e instanceof Error ? e.message : String(e))
      }
    }
    if (kind === 'subagent' && conversationId !== null) {
      // The subagent's own runner answers, so the three-at-once limit and its tools still apply.
      try {
        await api.subagentMessage(conversationId, text)
        setDraft('')
        setMessages(await api.getMessages(conversationId))
        setSelf(await api.subagentStatus(conversationId))
      } catch (e) {
        setError(String(e))
      }
      return
    }
    try {
      setPreparing(true)
      const sent = await api.sendMessage(conversationId, text, folder, images)
      setDraft('')
      setImages([])
      setMessages((m) => [...m, sent.message])
      if (conversationId === null) {
        setConversationId(sent.conversation.id)
        onCreated(sent.conversation)
        // sendMessage only persists the owner turn. Set privacy before the first model call.
        if (temporary) {
          try {
            await api.setTemporaryMemory(sent.conversation.id, true)
          } catch (e) {
            setTemporary(null)
            throw new Error(`Memory could not be turned off. No request sent. Retry the memory switch. ${e}`)
          }
        }
        if (persona !== null) await api.setPersona(sent.conversation.id, persona)
        if (coding) await api.setMode(sent.conversation.id, 'coding', extraGroups)
      }
      setPreparing(false)
      await runTurn(sent.conversation.id, false)
    } catch (e) {
      setError(String(e))
    } finally {
      setPreparing(false)
    }
  }

  function regenerate() {
    if (conversationId === null || requestId || (kind === 'chat' && temporary === null)) return
    // Mirror the backend: drop everything after the last user message.
    setMessages((m) => {
      const lastUser = m.findLastIndex((x) => x.role === 'user')
      return lastUser < 0 ? m : m.slice(0, lastUser + 1)
    })
    void runTurn(conversationId, true)
  }

  const complete = useCompletion(draft, input, folder)
  const slash = useSlash(draft, props.personas)

  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (slash.items.length > 0) {
      const pick = slash.onKeyDown(e)
      if (pick === true) return
      if (typeof pick === 'string') {
        e.preventDefault()
        // Commands with an argument wait for it; the rest run at once.
        if (pick === '/model' || pick === '/persona') return setDraft(`${pick} `)
        setDraft(pick)
        return void runCommand(pick).then(
          () => setDraft(''),
          (err) => setError(String(err)),
        )
      }
    }
    if (complete.onKeyDown(e, setDraft)) return
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void send()
    }
  }

  const busy = requestId !== null || selfRunning || preparing || savingMemory
  useEffect(() => onBusyChange(busy), [busy, onBusyChange])
  const last = messages.at(-1)
  const streamingText = last && isPending(last) && last.role === 'assistant' && (last.content || last.reasoning)
  const canRegenerate = !busy && conversationId !== null && last !== undefined && kind !== 'subagent'
  const refs = api.parseRefs(draft)
  const folderChoices = folder && !folders.includes(folder) ? [folder, ...folders] : folders

  // Each turn's "Files changed" goes after its last message, before the next user message.
  const turnsByUser = new Map<number, api.TurnSummary[]>()
  for (const t of turns) turnsByUser.set(t.user_message_id, [...(turnsByUser.get(t.user_message_id) ?? []), t])
  const thread: ReactNode[] = []
  let userId: number | null = null
  const lastAssistant = messages.findLast((m) => m.role === 'assistant')
  messages.forEach((m, i) => {
    if (m.role === 'user') userId = m.id
    if (m.role !== 'tool') {
      thread.push(
        <MessageView
          key={m.id}
          message={m}
          results={results}
          live={busy && isPending(m) && m === last}
          busy={busy}
          onRegenerate={canRegenerate && m === lastAssistant && last?.role !== 'user' ? regenerate : undefined}
        />,
      )
    }
    const next = messages[i + 1]
    if (userId !== null && (!next || next.role === 'user') && m.role === 'assistant' && !(busy && !next)) {
      const receipt = receipts[userId]
      if (receipt && temporary === false) {
        thread.push(
          <div className="memory-receipt" key={`learning-${userId}`} role="status">
            <Brain size={13} aria-hidden="true" />{receipt.split(',').join(' · ')}
          </div>,
        )
      }
      const used = usedByMessage.get(userId)
      if (used?.length) {
        thread.push(
          <details key={`recall-${userId}`} className="recall-details">
            <summary>Memories used · {used.length}</summary>
            <ul>
              {used.map((item) => (
                <li key={item.memory_id}>{item.content}<small>{item.reason}</small></li>
              ))}
            </ul>
          </details>,
        )
      }
    }
    if (!coding && userId !== null && (!next || next.role === 'user') && !(busy && !next)) {
      for (const t of turnsByUser.get(userId) ?? []) {
        thread.push(<FilesChanged key={t.id} turn={t} busy={busy} onRollback={() => void rollback(t.id)} />)
      }
    }
  })

  const changedTurns = coding ? [...turns].reverse() : []
  useDismiss(toolsMenu)

  return (
    <section className={coding ? 'chat coding' : 'chat'} hidden={!active}>
      <header className="chat-head" data-tauri-drag-region>
        {kind !== 'chat' && <span className="chip kind-chip">{kind === 'subagent' ? 'Subagent' : 'Scheduled'}</span>}
        {git && (
          <span className="git-chip" title={`${git.dirty} changed file${git.dirty === 1 ? '' : 's'}${git.ahead || git.behind ? `, ${git.ahead} ahead, ${git.behind} behind` : ''}`}>
            <GitBranch size={12} strokeWidth={1.5} aria-hidden /> {git.branch ?? 'detached'}
            {git.dirty > 0 && <span className="git-dirty">{git.dirty} changed</span>}
          </span>
        )}
        {coding && codingInfo && (
          <span
            className={`chip sandbox-badge ${codingInfo.sandboxed ? 'ok' : 'warn'}`}
            title={codingInfo.sandboxed ? `Commands in the project run in Docker (${codingInfo.image})` : (codingInfo.docker_note ?? '')}
          >
            {codingInfo.sandboxed ? 'Sandboxed: Docker' : 'Commands on host (approval)'}
          </span>
        )}
        {coding && (
          <details className="extra-tools" ref={toolsMenu}>
            <summary className="chip">Tools{extraGroups.length > 0 ? ` +${extraGroups.length}` : ''}</summary>
            <div className="extra-tools-menu">
              <p className="muted small-text">Read, write, patch, search, terminal and git are always on. Add more for this chat:</p>
              {props.toolGroups
                .filter(([id]) => !CODING_BASE.includes(id))
                .map(([id, label]) => (
                  <label key={id} className="toggle small-text">
                    <input
                      type="checkbox"
                      checked={extraGroups.includes(id)}
                      disabled={busy}
                      onChange={(e) => void changeMode('coding', e.target.checked ? [...extraGroups, id] : extraGroups.filter((g) => g !== id))}
                    />
                    {label}
                  </label>
                ))}
            </div>
          </details>
        )}
        {contextFiles.length > 0 && (
          <span className="context-files">
            Context:
            {contextFiles.map((p) => (
              <span key={p} className="chip" title={p}>
                {p.split(/[\\/]/).pop()}
              </span>
            ))}
          </span>
        )}
      </header>
      {coding && !folder && (
        <div className="coding-note small-text">Pick the project folder below the message box. It must be a writable folder in Settings for edits to apply.</div>
      )}
      {coding && folder && codingInfo && !codingInfo.writable && (
        <div className="coding-note small-text">This folder is not writable, so edits will be refused. Add it to Writable folders in Settings.</div>
      )}
      {coding && codingInfo?.docker_note && (
        <div className="coding-note small-text">{codingInfo.docker_note} Until then, each command waits for your approval.</div>
      )}
      <div className="chat-body">
      <div className={`chat-main ${messages.length === 0 ? 'empty' : ''}`}>
      <div
        className="messages"
        ref={scroller}
        onScroll={(e) => {
          const el = e.currentTarget
          stickToBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40
        }}
      >
        <div className="thread">
          {messages.length === 0 && !error && (
            <div className="welcome">
              <div className="welcome-mark">
                <ArcherMark size={34} />
              </div>
              <span className="welcome-kicker">A.R.C.H.E.R.</span>
              <h1>What are we aiming at?</h1>
              <p className="muted">
                {model ? (
                  <>
                    Talking to <span className="mono">{model}</span>
                  </>
                ) : (
                  'Set a model in Settings to start.'
                )}
              </p>
              {model && (
                <div className="starters">
                  {STARTERS.map((s) => (
                    <button
                      key={s}
                      type="button"
                      className="starter"
                      onClick={() => {
                        setDraft(s)
                        input.current?.focus()
                      }}
                    >
                      {s}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
          {thread}
          {children.map((c) => (
            <SubagentCard key={c.id} agent={c} onOpen={() => onOpenChat(c.id)} onAnswer={answer} />
          ))}
          {self?.status === 'running' && (
            <div className="subagent-live muted small-text">
              <span className="tool-dot" aria-hidden /> {self.activity ?? 'Working'}…
              <button className="btn ghost small-btn" onClick={() => void api.subagentStop(self.id).catch((e) => setError(String(e)))}>
                Stop
              </button>
            </div>
          )}
          {self?.prompts.map((p) => (
            <BackgroundPromptCard key={p.id} prompt={p} onAnswer={answer} />
          ))}
          {prompts.map((p) =>
            p.type === 'approval' ? (
              <ApprovalCard key={p.id} request={p.request} onAnswer={(v) => answer(p.id, v)} />
            ) : (
              <QuestionCard key={p.id} question={p.question} onAnswer={(v) => answer(p.id, v)} />
            ),
          )}
          {busy && !streamingText && prompts.length === 0 && (
            <span className="typing" role="status">
              <i aria-hidden /> Taking aim…
            </span>
          )}
          {notice && (
            <div className="turn-notice" role="status">
              <Info size={13} strokeWidth={1.5} aria-hidden /> {notice}
            </div>
          )}
          {error && (
            <div className="turn-error" role="alert">
              <span>{error}</span>
            </div>
          )}
          {canRegenerate && last.role === 'user' && (
            <div className="turn-actions">
              <button className="btn ghost small-btn" onClick={regenerate}>
                <RotateCcw size={13} strokeWidth={1.5} /> Retry
              </button>
            </div>
          )}
        </div>
      </div>
      <div className="composer-dock">
      {todos.length > 0 && <TodoList items={todos} />}
      <form
        className="composer"
        onSubmit={(e) => {
          e.preventDefault()
          void send()
        }}
        onDragOver={(e) => {
          if ([...e.dataTransfer.items].some((i) => i.type.startsWith('image/'))) e.preventDefault()
        }}
        onDrop={(e) => {
          if (addImageFiles([...e.dataTransfer.files])) e.preventDefault()
        }}
      >
        <div className="composer-input">
          {slash.items.length > 0 && (
            <ul className="completions" role="listbox" aria-label="Commands">
              {slash.items.map(([cmd, hint], i) => (
                <li key={cmd} role="option" aria-selected={i === slash.index}>
                  <button
                    type="button"
                    className={i === slash.index ? 'active' : ''}
                    onMouseDown={(e) => {
                      e.preventDefault()
                      if (cmd === '/model' || cmd === '/persona') return setDraft(`${cmd} `)
                      void runCommand(cmd).then(() => setDraft(''), (err) => setError(String(err)))
                    }}
                  >
                    <span className="mono">{cmd}</span> <span className="muted">{hint}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
          {slash.items.length === 0 && complete.items.length > 0 && (
            <ul className="completions" role="listbox" aria-label="Path suggestions">
              {complete.items.map((s, i) => (
                <li key={s} role="option" aria-selected={i === complete.index}>
                  <button
                    type="button"
                    className={i === complete.index ? 'active' : ''}
                    onMouseDown={(e) => {
                      e.preventDefault()
                      complete.accept(s, setDraft)
                    }}
                  >
                    @{s}
                  </button>
                </li>
              ))}
              {!folder && <li className="completions-hint muted small-text">Pick a working folder below to attach its files.</li>}
            </ul>
          )}
          {refs.length > 0 && (
            <div className="chips">
              {refs.map((r) => (
                <span key={r} className="chip ref">
                  @{r}
                  <button type="button" aria-label={`Remove @${r}`} onClick={() => setDraft((d) => removeRef(d, r))}>
                    <X size={11} strokeWidth={1.5} />
                  </button>
                </span>
              ))}
            </div>
          )}
          {images.length > 0 && (
            <div className="thumbs">
              {images.map((src, i) => (
                <span key={i} className="thumb">
                  <img src={src} alt={`Attached image ${i + 1}`} />
                  <button type="button" aria-label={`Remove image ${i + 1}`} onClick={() => setImages((l) => l.filter((_, j) => j !== i))}>
                    ✕
                  </button>
                </span>
              ))}
            </div>
          )}
          <textarea
            ref={input}
            onPaste={(e) => {
              if (addImageFiles([...e.clipboardData.files])) e.preventDefault()
            }}
            value={draft}
            onChange={(e) => {
              setDraft(e.target.value)
              complete.onCaret(e.target)
            }}
            onSelect={(e) => complete.onCaret(e.currentTarget)}
            onBlur={complete.close}
            onKeyDown={onKeyDown}
            placeholder={model ? 'Message Archer (@ to attach, / for commands)' : 'Set a model in Settings first'}
            rows={1}
            autoFocus={!MOBILE} // a phone would pop its keyboard over every chat you open
            aria-label="Message"
          />
        </div>
        <div className="composer-bar">
          <button type="button" className="model-badge" onClick={props.onModelClick} title="Switch model">
            <Box size={12} strokeWidth={1.5} aria-hidden />
            <span>{model || 'No model'}</span>
          </button>
          {props.tokenRate && rate !== null && (
            <span className="tok-rate" title="Tokens per second for this reply, estimated from the stream">
              {rate.toFixed(rate < 10 ? 1 : 0)} tok/s
            </span>
          )}
          <span className="spacer" />
          {/* iOS can't capture the screen; its picker offers Photos, the camera and Files instead. */}
          {MOBILE ? (
            <label className="icon-btn" title="Attach photos" aria-label="Attach photos" aria-disabled={busy}>
              <ImagePlus size={16} strokeWidth={1.5} />
              <input
                type="file"
                accept="image/*"
                multiple
                disabled={busy}
                style={{ display: 'none' }}
                onChange={(e) => {
                  addImageFiles([...(e.target.files ?? [])])
                  e.target.value = ''
                }}
              />
            </label>
          ) : (
            <button
              type="button"
              className="icon-btn"
              disabled={capturing || busy}
              onClick={(e) => void capture(e.shiftKey)}
              title="Capture the screen and attach it. Shift-click to pick a window."
              aria-label={capturing ? 'Capturing screen' : 'Capture screen'}
            >
              {capturing ? <Loader2 size={16} strokeWidth={1.5} className="animate-spin" /> : <Camera size={16} strokeWidth={1.5} />}
            </button>
          )}
          {kind !== 'subagent' && (
            <VoiceButton onTranscript={(t) => void send(t)} busy={busy} armed={armed} onArmedHandled={() => setArmed(false)} />
          )}
          {busy ? (
            <button
              type="button"
              className="send-btn stop"
              aria-label="Stop"
              title="Stop"
              onClick={() => (requestId ? api.stopGeneration(requestId) : self && api.subagentStop(self.id))}
            >
              <Square size={12} strokeWidth={0} fill="currentColor" />
            </button>
          ) : (
            <button type="submit" className="send-btn" aria-label="Send" title="Send (Enter)" disabled={(!draft.trim() && images.length === 0) || !model}>
              <ArrowUp size={17} strokeWidth={2} />
            </button>
          )}
        </div>
      </form>
      <div className="composer-meta">
        {kind === 'chat' && (
          <button
            type="button"
            className={`picker recall-switch ${temporary ? 'on' : ''}`}
            aria-pressed={temporary ?? undefined}
            disabled={busy}
            onClick={() => void toggleTemporary()}
            title="Turn off long-term memory for this chat. Chat history is still saved."
          >
            <Brain size={13} strokeWidth={1.5} aria-hidden />
            {temporary === null ? 'Memory unknown' : temporary ? 'Memory off' : 'Memory on'}
          </button>
        )}
        {/* Coding mode and working folders need a desktop: no folders or shell on iOS. */}
        {kind === 'chat' && !MOBILE && (
          <button
            type="button"
            className={`picker ${coding ? 'on' : ''}`}
            aria-pressed={coding}
            disabled={busy}
            onClick={() => void changeMode(coding ? 'chat' : 'coding')}
            title="Coding mode: a focused coding agent with direct edits in the project folder and a tight toolset"
          >
            {coding ? <Code size={13} strokeWidth={1.5} aria-hidden /> : <MessageSquare size={13} strokeWidth={1.5} aria-hidden />}
            {coding ? 'Coding' : 'Chat'}
          </button>
        )}
        {!MOBILE && <Picker icon={<Folder size={13} strokeWidth={1.5} aria-hidden />} label={folder ? folder.split(/[\\/]/).filter(Boolean).pop()! : 'No folder'} title={folder ?? 'No working folder'}>
          <select
            value={folder ?? ''}
            onChange={(e) => (e.target.value === ADD_FOLDER ? props.onAddFolder() : void changeFolder(e.target.value || null))}
            disabled={busy}
            aria-label="Working folder"
          >
            <option value="">No working folder</option>
            {folderChoices.map((f) => (
              <option key={f} value={f}>
                {f}
              </option>
            ))}
            <option value={ADD_FOLDER}>Add a folder in Settings…</option>
          </select>
        </Picker>}
        {props.personas.length > 0 && (
          <Picker icon={<UserRound size={13} strokeWidth={1.5} aria-hidden />} label={persona ?? (props.defaultPersona || 'No persona')}>
            <select
              value={persona ?? ''}
              onChange={(e) => void changePersona(e.target.value || null).catch((err) => setError(String(err)))}
              disabled={busy}
              aria-label="Persona"
            >
              <option value="">{props.defaultPersona ? `Default (${props.defaultPersona})` : 'No persona'}</option>
              {props.personas.map((p) => (
                <option key={p} value={p}>
                  {p}
                </option>
              ))}
            </select>
          </Picker>
        )}
        <span className="spacer" />
        {props.permissionMode !== 'ask' && (
          <span
            className={`picker static mode-chip ${props.permissionMode}`}
            title={props.permissionMode === 'full' ? 'File changes, commands and scripts run without asking. Change it in Settings > Permissions.' : 'File changes in writable folders apply without asking. Change it in Settings > Permissions.'}
          >
            {props.permissionMode === 'full' ? <ShieldAlert size={13} strokeWidth={1.5} aria-hidden /> : <ShieldCheck size={13} strokeWidth={1.5} aria-hidden />}
            {props.permissionMode === 'full' ? 'Full access' : 'Auto-approve edits'}
          </span>
        )}
      </div>
      </div>
      </div>
      {coding && (
        <aside className="changes-panel" aria-label="Files changed">
          <div className="changes-title">Files changed</div>
          {changedTurns.length === 0 && (
            <p className="muted small-text">Edits from each turn show here, with a one-click roll back.</p>
          )}
          {changedTurns.map((t) => (
            <FilesChanged key={t.id} turn={t} busy={busy} onRollback={() => void rollback(t.id)} />
          ))}
        </aside>
      )}
      </div>

      {diff !== null && (
        <Panel title="Uncommitted changes" wide onClose={() => setDiff(null)}>
          <div className="panel-body">
            <DiffView text={diff} />
          </div>
        </Panel>
      )}
    </section>
  )
}

/** A quiet label over a native <select>: the menu and keyboard stay native, the closed state shows a short name. */
function Picker({ icon, label, title, children }: { icon: ReactNode; label: string; title?: string; children: ReactNode }) {
  return (
    <label className="picker" title={title}>
      {icon}
      <span className="picker-label">{label}</span>
      <ChevronDown size={12} strokeWidth={1.5} aria-hidden />
      {children}
    </label>
  )
}

/** Colours a unified diff by line. */
function DiffView({ text }: { text: string }) {
  return (
    <pre className="diff">
      {text.split('\n').map((line, i) => {
        const kind = line.startsWith('@@') ? 'hunk' : line.startsWith('+') ? 'add' : line.startsWith('-') ? 'del' : ''
        return (
          <span key={i} className={kind}>
            {line}
            {'\n'}
          </span>
        )
      })}
    </pre>
  )
}

function FilesChanged({ turn, busy, onRollback }: { turn: api.TurnSummary; busy: boolean; onRollback: () => void }) {
  const [confirming, setConfirming] = useState(false)
  useEffect(() => {
    if (!confirming) return
    const t = setTimeout(() => setConfirming(false), 3000)
    return () => clearTimeout(t)
  }, [confirming])
  const changed = turn.files.filter((f) => f.status !== 'unchanged')
  if (turn.rolled_back) return <div className="files-changed rolled muted small-text">This turn's file changes were rolled back.</div>
  if (changed.length === 0) return null
  return (
    <div className="files-changed">
      <div className="files-head">
        <span>
          Files changed <span className="muted">({changed.length})</span>
        </span>
        <button
          className={`btn small-btn ${confirming ? 'danger' : 'ghost'}`}
          disabled={busy}
          onClick={() => (confirming ? onRollback() : setConfirming(true))}
        >
          {confirming ? 'Confirm roll back' : 'Roll back this turn'}
        </button>
      </div>
      {changed.map((f) => (
        <details key={f.path} className="file-change">
          <summary>
            <span className={`file-status ${f.status}`}>{f.status}</span>
            <span className="tool-subject" title={f.path}>
              {f.path}
            </span>
          </summary>
          <DiffView text={f.diff} />
        </details>
      ))}
    </div>
  )
}

/** The `/` command menu: command names, then model names after `/model `. */
function useSlash(draft: string, personas: string[]) {
  const [index, setIndex] = useState(0)
  const [models, setModels] = useState<string[] | null>(null)
  const wantsModels = draft.startsWith('/model ')
  const wantsPersona = draft.startsWith('/persona ')
  useEffect(() => {
    if (wantsModels && models === null) api.listModels().then(setModels, () => setModels([]))
  }, [wantsModels, models])

  let items: [string, string][] = []
  if (wantsModels) {
    const typed = draft.slice(7).trim().toLowerCase()
    items = (models ?? []).filter((m) => m.toLowerCase().includes(typed)).slice(0, 20).map((m) => [`/model ${m}`, ''])
  } else if (wantsPersona) {
    const typed = draft.slice(9).trim().toLowerCase()
    items = [...personas, 'default'].filter((p) => p.toLowerCase().includes(typed)).map((p) => [`/persona ${p}`, ''])
  } else if (/^\/\S*$/.test(draft)) {
    items = SLASH_COMMANDS.filter(([c]) => c.startsWith(draft))
  }
  const key = items.map((i) => i[0]).join()
  useEffect(() => setIndex(0), [key])

  /** True when the key only moved the selection; the picked command on Enter/Tab. */
  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>): boolean | string {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      const step = e.key === 'ArrowDown' ? 1 : -1
      setIndex((i) => (i + step + items.length) % items.length)
      return true
    }
    if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Tab') return items[Math.min(index, items.length - 1)][0]
    return false
  }
  return { items, index, onKeyDown }
}

function MessageView(props: {
  message: api.StoredMessage
  results: Map<string, api.StoredMessage>
  /** This is the message currently streaming. */
  live: boolean
  busy: boolean
  /** Set on the latest reply when it can be regenerated. */
  onRegenerate?: () => void
}) {
  const { message: m, results, live, busy } = props
  if (m.role === 'user') {
    const { text, refs } = api.splitAttachments(m.content)
    return (
      <div className="msg user">
        <div className="bubble">
          {m.images.length > 0 && (
            <div className="thumbs">
              {m.images.map((src, i) => (
                <span key={i} className="thumb">
                  <img src={src} alt={`Image ${i + 1}`} />
                </span>
              ))}
            </div>
          )}
          {text}
          {refs.length > 0 && (
            <div className="chips">
              {refs.map((r) => (
                <span key={r} className="chip ref">
                  @{r}
                </span>
              ))}
            </div>
          )}
        </div>
      </div>
    )
  }
  const thinking = live && !m.content && m.tool_calls.length === 0
  const tools = m.tool_calls.length > 0 && (
    <div className="tool-calls">
      {m.tool_calls.map((c) => {
        const result = results.get(`${m.id}:${c.id}`)
        return <ToolCallView key={c.id} call={c} result={result} running={busy && !result} />
      })}
    </div>
  )
  // Tool-only rounds sit as bare pills under the previous reply instead of starting a new bubble.
  if (!m.content && !m.reasoning) return <div className="msg assistant tools-only">{tools}</div>
  return (
    <div className="msg assistant">
      <div className="ai-bubble">
        {m.reasoning && (
          <details className="reasoning" open={thinking}>
            <summary>
              <ChevronRight size={13} strokeWidth={1.5} aria-hidden />
              {thinking ? 'Thinking…' : 'Thoughts'}
            </summary>
            <div className="reasoning-body">{m.reasoning}</div>
          </details>
        )}
        {m.content && <Markdown text={m.content} />}
        {tools}
      </div>
      {m.content && !live && <MessageActions text={m.content} onRegenerate={props.onRegenerate} />}
    </div>
  )
}

/** Copy and regenerate, revealed on hover. */
function MessageActions({ text, onRegenerate }: { text: string; onRegenerate?: () => void }) {
  const [copied, setCopied] = useState(false)
  async function copy() {
    await navigator.clipboard.writeText(text)
    setCopied(true)
    setTimeout(() => setCopied(false), 1200)
  }
  return (
    <div className="msg-actions">
      <button type="button" className="icon-btn" onClick={() => void copy()} aria-label={copied ? 'Copied' : 'Copy reply'} title={copied ? 'Copied' : 'Copy'}>
        {copied ? <Check size={14} strokeWidth={1.5} /> : <Copy size={14} strokeWidth={1.5} />}
      </button>
      {onRegenerate && (
        <button type="button" className="icon-btn" onClick={onRegenerate} aria-label="Regenerate reply" title="Regenerate">
          <RotateCcw size={14} strokeWidth={1.5} />
        </button>
      )}
    </div>
  )
}

const TOOL_ICONS = { running: Loader2, failed: X, done: Check, stopped: CircleSlash }

function ToolCallView({ call, result, running }: { call: api.ToolCall; result?: api.StoredMessage; running: boolean }) {
  const { label, subject } = api.describeCall(call)
  const failed = result ? api.isToolError(result) : false
  const state = running ? 'running' : failed ? 'failed' : result ? 'done' : 'stopped'
  const Icon = TOOL_ICONS[state]

  return (
    <details className={`tool-call ${state}`}>
      <summary>
        <Icon size={13} strokeWidth={2} className="tool-icon" aria-label={state} />
        <span className="tool-label">{running ? `${label}…` : label}</span>
        {subject && (
          <>
            <span className="tool-sep" aria-hidden>
              ·
            </span>
            <span className="tool-subject">{subject}</span>
          </>
        )}
        {failed && <span className="tool-flag">failed</span>}
        <ChevronRight size={12} strokeWidth={1.5} className="tool-chevron" aria-hidden />
      </summary>
      <div className="tool-body">
        <div className="tool-section">Arguments</div>
        <pre>{prettyJson(call.function.arguments)}</pre>
        {result && (
          <>
            <div className="tool-section">Result</div>
            <pre>{result.content}</pre>
          </>
        )}
      </div>
    </details>
  )
}

function prettyJson(text: string) {
  try {
    return JSON.stringify(JSON.parse(text || '{}'), null, 2)
  } catch {
    return text
  }
}

/** Closes an open <details> popover on a click outside it or on Escape, like a menu. */
function useDismiss(ref: RefObject<HTMLDetailsElement | null>) {
  useEffect(() => {
    const close = (e: Event) => {
      const el = ref.current
      if (!el?.open) return
      if (e instanceof KeyboardEvent ? e.key === 'Escape' : !el.contains(e.target as Node)) el.open = false
    }
    document.addEventListener('pointerdown', close)
    document.addEventListener('keydown', close)
    return () => {
      document.removeEventListener('pointerdown', close)
      document.removeEventListener('keydown', close)
    }
  }, [ref])
}

/** `@` path autocomplete for the composer. */
function useCompletion(draft: string, input: RefObject<HTMLTextAreaElement | null>, folder: string | null) {
  const [token, setToken] = useState<{ start: number; end: number; typed: string } | null>(null)
  const [items, setItems] = useState<string[]>([])
  const [index, setIndex] = useState(0)

  useEffect(() => {
    if (!token) return setItems([])
    const t = setTimeout(() => {
      api.completePath(folder, token.typed).then(
        (paths) => {
          setItems([...('diff'.startsWith(token.typed) ? ['diff'] : []), ...paths])
          setIndex(0)
        },
        () => setItems([]),
      )
    }, 120)
    return () => clearTimeout(t)
  }, [token, folder])

  function onCaret(el: HTMLTextAreaElement) {
    const caret = el.selectionStart
    const start = el.value.slice(0, caret).search(/\S*$/)
    const word = el.value.slice(start, caret)
    const live = el.selectionEnd === caret && word.startsWith('@') && !/^@https?:/.test(word)
    setToken((t) => (live ? (t?.start === start && t.typed === word.slice(1) ? t : { start, end: caret, typed: word.slice(1) }) : null))
  }

  function accept(s: string, setDraft: (d: string) => void) {
    if (!token) return
    const insert = `@${s}${s.endsWith('/') ? '' : ' '}`
    const next = draft.slice(0, token.start) + insert + draft.slice(token.end)
    setDraft(next)
    const caret = token.start + insert.length
    setItems([])
    requestAnimationFrame(() => {
      const el = input.current
      if (!el) return
      el.focus()
      el.setSelectionRange(caret, caret)
      onCaret(el) // keeps suggesting inside a folder
    })
  }

  /** Handles the key if the popup is open; returns true when it did. */
  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>, setDraft: (d: string) => void) {
    if (items.length === 0) return false
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const step = e.key === 'ArrowDown' ? 1 : -1
      setIndex((i) => (i + step + items.length) % items.length)
    } else if (e.key === 'Enter' || e.key === 'Tab') {
      accept(items[index], setDraft)
    } else if (e.key === 'Escape') {
      setToken(null)
    } else {
      return false
    }
    e.preventDefault()
    return true
  }

  const close = () => setToken(null)
  return { items, index, onCaret, accept, onKeyDown, close }
}

function TodoList({ items }: { items: api.TodoItem[] }) {
  const glyph = { pending: '○', in_progress: '◐', done: '✓' }
  return (
    <ul className="todos" aria-label="Task list">
      {items.map((t, i) => (
        <li key={i} className={t.status}>
          <span className="todo-glyph" aria-label={t.status.replace('_', ' ')}>
            {glyph[t.status]}
          </span>
          {t.text}
        </li>
      ))}
    </ul>
  )
}

const APPROVAL_TITLES = {
  command: 'Run command?',
  code: 'Run script?',
  write: 'Write file?',
  patch: 'Edit file?',
  delete: 'Move to the Trash?',
  delete_permanent: 'Delete permanently?',
  move: 'Move?',
  copy: 'Copy?',
  mkdir: 'Create folder?',
  skill: 'Save skill?',
  schedule: 'Save scheduled task?',
  browser: 'Click in the browser?',
  browser_eval: 'Run JavaScript in the browser?',
  screenshot: 'Capture the screen?',
  computer: 'Control this computer?',
}

/** An approval or question from a turn running in the background. */
function BackgroundPromptCard({ prompt, onAnswer }: { prompt: api.BackgroundPrompt; onAnswer: (id: string, v: unknown) => void }) {
  const e = prompt.event
  if (e.type === 'approval') return <ApprovalCard request={e.request} onAnswer={(v) => onAnswer(prompt.id, v)} />
  if (e.type === 'question') return <QuestionCard question={e.question} onAnswer={(v) => onAnswer(prompt.id, v)} />
  return null
}

const STATUS_LABELS: Record<api.Subagent['status'], string> = {
  running: 'Running',
  done: 'Done',
  failed: 'Failed',
  stopped: 'Stopped',
  idle: 'Finished earlier',
}

/** One subagent this chat started: live status, its prompts, and its answer. */
function SubagentCard({ agent: a, onOpen, onAnswer }: { agent: api.Subagent; onOpen: () => void; onAnswer: (id: string, v: unknown) => void }) {
  const state = a.status === 'running' ? 'running' : a.status === 'failed' ? 'failed' : a.status === 'stopped' ? 'stopped' : 'done'
  return (
    <div className="subagent">
      <details className={`tool-call ${state}`} open={a.prompts.length > 0 || undefined}>
        <summary>
          <span className="tool-dot" aria-hidden />
          <span className="tool-label">Subagent</span>
          <span className="tool-subject" title={a.title}>
            {a.title}
          </span>
          <span className="subagent-status muted">{a.status === 'running' ? (a.activity ?? 'Running') : STATUS_LABELS[a.status]}</span>
        </summary>
        <div className="tool-body">
          {a.error && <div className="turn-error">{a.error}</div>}
          {a.answer ? <Markdown text={a.answer} /> : <p className="muted small-text">No answer yet.</p>}
          <div className="prompt-actions">
            <button className="btn small-btn" onClick={onOpen}>
              Open as chat
            </button>
            {a.status === 'running' && (
              <button className="btn ghost small-btn" onClick={() => void api.subagentStop(a.id)}>
                Stop
              </button>
            )}
          </div>
        </div>
      </details>
      {a.prompts.map((p) => (
        <BackgroundPromptCard key={p.id} prompt={p} onAnswer={onAnswer} />
      ))}
    </div>
  )
}

function ApprovalCard({ request, onAnswer }: { request: api.ApprovalRequest; onAnswer: (v: string) => void }) {
  return (
    <div className="prompt-card" role="group" aria-label={APPROVAL_TITLES[request.kind]}>
      <div className="prompt-title">{APPROVAL_TITLES[request.kind]}</div>
      <pre className="prompt-subject">{request.subject}</pre>
      {(request.kind === 'command' || request.kind === 'code') && <div className="muted small-text">in {request.folder}</div>}
      {(request.kind === 'browser' || request.kind === 'browser_eval') && <div className="muted small-text">on {request.folder}</div>}
      {request.kind === 'computer' && request.folder && <div className="muted small-text">{request.folder} is in front</div>}
      {request.detail && (
        <details className="prompt-detail" open={request.kind === 'code' || request.kind === 'browser_eval' || request.kind === 'browser'}>
          <summary>{request.kind === 'patch' ? 'Show change' : request.kind === 'code' || request.kind === 'browser_eval' ? 'Script' : request.kind === 'browser' ? 'Details' : 'Show content'}</summary>
          <pre>{request.detail}</pre>
        </details>
      )}
      <div className="prompt-actions">
        <button className={`btn small-btn ${request.kind === 'delete_permanent' ? 'danger' : 'primary'}`} onClick={() => onAnswer('once')} autoFocus>
          {request.kind === 'delete_permanent' ? 'Delete permanently' : 'Approve once'}
        </button>
        {request.prefix && (
          <button className="btn small-btn" onClick={() => onAnswer('always')}>
            Always allow <code>{request.prefix}</code> in this folder
          </button>
        )}
        {request.kind === 'computer' && (
          <button className="btn small-btn" onClick={() => onAnswer('always')}>
            Allow for this chat
          </button>
        )}
        <button className="btn ghost small-btn" onClick={() => onAnswer('deny')}>
          Deny
        </button>
      </div>
    </div>
  )
}

function QuestionCard({ question, onAnswer }: { question: api.Question; onAnswer: (v: string | string[]) => void }) {
  const [picked, setPicked] = useState<string[]>([])
  const [text, setText] = useState('')
  return (
    <div className="prompt-card" role="group" aria-label="Question">
      <div className="prompt-title">{question.question}</div>
      {question.kind === 'single' && (
        <div className="prompt-actions">
          {question.options.map((o) => (
            <button key={o} className="btn small-btn" onClick={() => onAnswer(o)}>
              {o}
            </button>
          ))}
        </div>
      )}
      {question.kind === 'multi' && (
        <>
          {question.options.map((o) => (
            <label key={o} className="toggle">
              <input
                type="checkbox"
                checked={picked.includes(o)}
                onChange={(e) => setPicked(e.target.checked ? [...picked, o] : picked.filter((x) => x !== o))}
              />
              {o}
            </label>
          ))}
          <div className="prompt-actions">
            <button className="btn primary small-btn" onClick={() => onAnswer(picked)}>
              Submit
            </button>
          </div>
        </>
      )}
      {question.kind === 'text' && (
        <>
          <textarea className="code-input prose-input" value={text} onChange={(e) => setText(e.target.value)} rows={3} autoFocus />
          <div className="prompt-actions">
            <button className="btn primary small-btn" onClick={() => onAnswer(text)} disabled={!text.trim()}>
              Submit
            </button>
          </div>
        </>
      )}
    </div>
  )
}
