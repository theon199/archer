import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react'
import * as api from './api.ts'
import Markdown from './Markdown.tsx'
import Panel from './Panel.tsx'

type Props = {
  /** Conversation to open; null starts a new one. */
  initialId: number | null
  initialFolder: string | null
  /** Approved and writable folders, the choices for a working folder. */
  folders: string[]
  model: string
  onCreated: (c: api.Conversation) => void
  onActivity: () => void
  /** The chat's working folder changed (new shells start there). */
  onFolderChange: (folder: string | null) => void
  /** `/new` and `/clear`: open a fresh chat, in `folder` when given. */
  onNewChat: (folder: string | null) => void
  /** `/model <name>` saved a new model. */
  onModelChange: (model: string) => void
}

/** Composer commands, shown in the `/` menu. */
const SLASH_COMMANDS: [string, string][] = [
  ['/rollback', 'Undo the file changes of the latest turn'],
  ['/diff', "Show the working folder's uncommitted changes"],
  ['/clear', 'Start a fresh chat in the same folder'],
  ['/new', 'Start a new chat'],
  ['/model', 'Switch the model'],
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
    default:
      return msgs // prompts and todos live outside the message list
  }
}

type Prompt =
  | { id: string; type: 'approval'; request: api.ApprovalRequest }
  | { id: string; type: 'question'; question: api.Question }

/** Removes every `@ref` word for `ref` (see `api.parseRefs`) from the draft. */
function removeRef(draft: string, ref: string) {
  return draft
    .split(/(\s+)/)
    .filter((w) => !(w.startsWith('@') && w.slice(1).replace(/[.,;:!?)]+$/, '') === ref))
    .join('')
    .replace(/[ \t]{2,}/g, ' ')
}

export default function Chat(props: Props) {
  const { initialId, initialFolder, folders, model, onCreated, onActivity, onFolderChange, onNewChat, onModelChange } = props
  const [conversationId, setConversationId] = useState(initialId)
  const [messages, setMessages] = useState<api.StoredMessage[]>([])
  const [requestId, setRequestId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  const scroller = useRef<HTMLDivElement>(null)
  const stickToBottom = useRef(true)
  const input = useRef<HTMLTextAreaElement>(null)
  const pendingIds = useRef(0)
  const [folder, setFolder] = useState(initialFolder)
  const [contextFiles, setContextFiles] = useState<string[]>([])
  const [todos, setTodos] = useState<api.TodoItem[]>([])
  const [prompts, setPrompts] = useState<Prompt[]>([])
  const [turns, setTurns] = useState<api.TurnSummary[]>([])
  const [git, setGit] = useState<api.GitSummary | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [diff, setDiff] = useState<string | null>(null)

  const loadTurns = (id: number | null) => {
    if (id !== null) api.listCheckpoints(id).then(setTurns, () => {})
  }
  const loadGit = useCallback(() => {
    if (!folder) return setGit(null)
    api.gitSummary(folder).then(setGit, () => setGit(null))
  }, [folder])

  useEffect(() => onFolderChange(folder), [folder, onFolderChange])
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
        queue.push(e)
        frame ||= requestAnimationFrame(flush)
      })
      cancelAnimationFrame(frame)
      // Swap the live copies for what was actually saved.
      setMessages((m) => [...m.filter((x) => !isPending(x)), ...result.messages])
      if (result.error) setError(result.error)
    } catch (e) {
      cancelAnimationFrame(frame)
      setMessages((m) => m.filter((x) => !isPending(x)))
      setError(String(e))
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
      default:
        return false
    }
    return true
  }

  async function send() {
    const text = draft.trim()
    if (!text || requestId) return
    setError(null)
    setNotice(null)
    if (text.startsWith('/') && !text.includes('\n')) {
      try {
        if (await runCommand(text)) return setDraft('')
        // Unknown commands fall through as plain messages (a path like /etc/hosts, say).
      } catch (e) {
        return setError(e instanceof Error ? e.message : String(e))
      }
    }
    try {
      const sent = await api.sendMessage(conversationId, text, folder)
      setDraft('')
      setMessages((m) => [...m, sent.message])
      if (conversationId === null) {
        setConversationId(sent.conversation.id)
        onCreated(sent.conversation)
      }
      await runTurn(sent.conversation.id, false)
    } catch (e) {
      setError(String(e))
    }
  }

  function regenerate() {
    if (conversationId === null || requestId) return
    // Mirror the backend: drop everything after the last user message.
    setMessages((m) => {
      const lastUser = m.findLastIndex((x) => x.role === 'user')
      return lastUser < 0 ? m : m.slice(0, lastUser + 1)
    })
    void runTurn(conversationId, true)
  }

  const complete = useCompletion(draft, input, folder)
  const slash = useSlash(draft)

  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (slash.items.length > 0) {
      const pick = slash.onKeyDown(e)
      if (pick === true) return
      if (typeof pick === 'string') {
        e.preventDefault()
        // Commands with an argument wait for it; the rest run at once.
        if (pick === '/model') return setDraft('/model ')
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

  const busy = requestId !== null
  const last = messages.at(-1)
  const streamingText = last && isPending(last) && last.role === 'assistant' && (last.content || last.reasoning)
  const canRegenerate = !busy && conversationId !== null && last !== undefined
  const refs = api.parseRefs(draft)
  const folderChoices = folder && !folders.includes(folder) ? [folder, ...folders] : folders

  // Each turn's "Files changed" goes after its last message, before the next user message.
  const turnsByUser = new Map<number, api.TurnSummary[]>()
  for (const t of turns) turnsByUser.set(t.user_message_id, [...(turnsByUser.get(t.user_message_id) ?? []), t])
  const thread: ReactNode[] = []
  let userId: number | null = null
  messages.forEach((m, i) => {
    if (m.role === 'user') userId = m.id
    if (m.role !== 'tool') {
      thread.push(<MessageView key={m.id} message={m} results={results} live={busy && isPending(m) && m === last} busy={busy} />)
    }
    const next = messages[i + 1]
    if (userId !== null && (!next || next.role === 'user') && !(busy && !next)) {
      for (const t of turnsByUser.get(userId) ?? []) {
        thread.push(<FilesChanged key={t.id} turn={t} busy={busy} onRollback={() => void rollback(t.id)} />)
      }
    }
  })

  return (
    <section className="chat">
      <header className="chat-head">
        <select
          className="folder-select"
          value={folder ?? ''}
          onChange={(e) => void changeFolder(e.target.value || null)}
          disabled={busy}
          aria-label="Working folder"
          title={folder ?? 'No working folder'}
        >
          <option value="">No working folder</option>
          {folderChoices.map((f) => (
            <option key={f} value={f}>
              {f}
            </option>
          ))}
        </select>
        {git && (
          <span className="git-chip" title={`${git.dirty} changed file${git.dirty === 1 ? '' : 's'}${git.ahead || git.behind ? `, ${git.ahead} ahead, ${git.behind} behind` : ''}`}>
            <span aria-hidden>⎇</span> {git.branch ?? 'detached'}
            {git.dirty > 0 && <span className="git-dirty">{git.dirty} changed</span>}
          </span>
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
              <h1>What are we working on?</h1>
              <p className="muted">{model ? `Talking to ${model}` : 'Choose a model in Settings to start.'}</p>
            </div>
          )}
          {thread}
          {prompts.map((p) =>
            p.type === 'approval' ? (
              <ApprovalCard key={p.id} request={p.request} onAnswer={(v) => answer(p.id, v)} />
            ) : (
              <QuestionCard key={p.id} question={p.question} onAnswer={(v) => answer(p.id, v)} />
            ),
          )}
          {busy && !streamingText && prompts.length === 0 && <span className="typing" aria-label="Working" />}
          {notice && (
            <div className="turn-notice" role="status">
              {notice}
            </div>
          )}
          {error && (
            <div className="turn-error" role="alert">
              <span>{error}</span>
            </div>
          )}
          {canRegenerate && (
            <div className="turn-actions">
              <button className="btn ghost small-btn" onClick={regenerate}>
                {last.role === 'user' ? 'Retry' : 'Regenerate'}
              </button>
            </div>
          )}
        </div>
      </div>

      {todos.length > 0 && <TodoList items={todos} />}
      <form
        className="composer"
        onSubmit={(e) => {
          e.preventDefault()
          void send()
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
                      if (cmd === '/model') return setDraft('/model ')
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
            </ul>
          )}
          {refs.length > 0 && (
            <div className="chips">
              {refs.map((r) => (
                <span key={r} className="chip ref">
                  @{r}
                  <button type="button" aria-label={`Remove @${r}`} onClick={() => setDraft((d) => removeRef(d, r))}>
                    ✕
                  </button>
                </span>
              ))}
            </div>
          )}
          <textarea
            ref={input}
            value={draft}
            onChange={(e) => {
              setDraft(e.target.value)
              complete.onCaret(e.target)
            }}
            onSelect={(e) => complete.onCaret(e.currentTarget)}
            onBlur={complete.close}
            onKeyDown={onKeyDown}
            placeholder={model ? 'Message Archer… (@ to attach, / for commands)' : 'Set a model in Settings first'}
            rows={1}
            autoFocus
            aria-label="Message"
          />
        </div>
        {busy ? (
          <button type="button" className="btn" onClick={() => api.stopGeneration(requestId)}>
            Stop
          </button>
        ) : (
          <button type="submit" className="btn primary" disabled={!draft.trim() || !model}>
            Send
          </button>
        )}
      </form>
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
function useSlash(draft: string) {
  const [index, setIndex] = useState(0)
  const [models, setModels] = useState<string[] | null>(null)
  const wantsModels = draft.startsWith('/model ')
  useEffect(() => {
    if (wantsModels && models === null) api.listModels().then(setModels, () => setModels([]))
  }, [wantsModels, models])

  let items: [string, string][] = []
  if (wantsModels) {
    const typed = draft.slice(7).trim().toLowerCase()
    items = (models ?? []).filter((m) => m.toLowerCase().includes(typed)).slice(0, 20).map((m) => [`/model ${m}`, ''])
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
}) {
  const { message: m, results, live, busy } = props
  if (m.role === 'user') {
    const { text, refs } = api.splitAttachments(m.content)
    return (
      <div className="msg user">
        <div className="bubble">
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
  return (
    // Tool-only rounds tuck under the previous message instead of starting a new block.
    <div className={`msg assistant ${m.content || m.reasoning ? '' : 'tools-only'}`}>
      {m.reasoning && (
        <details className="reasoning" open={thinking}>
          <summary>{thinking ? 'Thinking…' : 'Thoughts'}</summary>
          <div className="reasoning-body">{m.reasoning}</div>
        </details>
      )}
      {m.content && <Markdown text={m.content} />}
      {m.tool_calls.length > 0 && (
        <div className="tool-calls">
          {m.tool_calls.map((c) => {
            const result = results.get(`${m.id}:${c.id}`)
            return <ToolCallView key={c.id} call={c} result={result} running={busy && !result} />
          })}
        </div>
      )}
    </div>
  )
}

function ToolCallView({ call, result, running }: { call: api.ToolCall; result?: api.StoredMessage; running: boolean }) {
  const { label, subject } = api.describeCall(call)
  const failed = result ? api.isToolError(result) : false
  const state = running ? 'running' : failed ? 'failed' : result ? 'done' : 'stopped'

  return (
    <details className={`tool-call ${state}`}>
      <summary>
        <span className="tool-dot" aria-hidden />
        <span className="tool-label">{running ? `${label}…` : label}</span>
        {subject && <span className="tool-subject">{subject}</span>}
        {failed && <span className="tool-flag">failed</span>}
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

const APPROVAL_TITLES = { command: 'Run command?', code: 'Run script?', write: 'Write file?', patch: 'Edit file?' }

function ApprovalCard({ request, onAnswer }: { request: api.ApprovalRequest; onAnswer: (v: string) => void }) {
  return (
    <div className="prompt-card" role="group" aria-label={APPROVAL_TITLES[request.kind]}>
      <div className="prompt-title">{APPROVAL_TITLES[request.kind]}</div>
      <pre className="prompt-subject">{request.subject}</pre>
      {(request.kind === 'command' || request.kind === 'code') && <div className="muted small-text">in {request.folder}</div>}
      {request.detail && (
        <details className="prompt-detail" open={request.kind === 'code'}>
          <summary>{request.kind === 'patch' ? 'Show change' : request.kind === 'code' ? 'Script' : 'Show content'}</summary>
          <pre>{request.detail}</pre>
        </details>
      )}
      <div className="prompt-actions">
        <button className="btn primary small-btn" onClick={() => onAnswer('once')} autoFocus>
          Approve once
        </button>
        {request.prefix && (
          <button className="btn small-btn" onClick={() => onAnswer('always')}>
            Always allow <code>{request.prefix}</code> in this folder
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
