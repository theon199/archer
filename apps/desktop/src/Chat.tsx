import { useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import * as api from './api.ts'
import Markdown from './Markdown.tsx'

type Props = {
  /** Conversation to open; null starts a new one. */
  initialId: number | null
  model: string
  onCreated: (c: api.Conversation) => void
  onActivity: () => void
}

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
  }
}

export default function Chat({ initialId, model, onCreated, onActivity }: Props) {
  const [conversationId, setConversationId] = useState(initialId)
  const [messages, setMessages] = useState<api.StoredMessage[]>([])
  const [requestId, setRequestId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  const scroller = useRef<HTMLDivElement>(null)
  const stickToBottom = useRef(true)
  const input = useRef<HTMLTextAreaElement>(null)
  const pendingIds = useRef(0)

  useEffect(() => {
    if (initialId === null) return
    api.getMessages(initialId).then(setMessages, (e) => setError(String(e)))
  }, [initialId])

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

  const results = useMemo(() => {
    const map = new Map<string, api.StoredMessage>()
    for (const m of messages) if (m.role === 'tool' && m.tool_call_id) map.set(m.tool_call_id, m)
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
      onActivity()
    }
  }

  async function send() {
    const text = draft.trim()
    if (!text || requestId) return
    setError(null)
    try {
      const sent = await api.sendMessage(conversationId, text)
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

  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void send()
    }
  }

  const busy = requestId !== null
  const last = messages.at(-1)
  const streamingText = last && isPending(last) && last.role === 'assistant' && (last.content || last.reasoning)
  const canRegenerate = !busy && conversationId !== null && last !== undefined

  return (
    <section className="chat">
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
          {messages.map((m) =>
            m.role === 'tool' ? null : (
              <MessageView key={m.id} message={m} results={results} live={busy && isPending(m) && m === last} busy={busy} />
            ),
          )}
          {busy && !streamingText && <span className="typing" aria-label="Working" />}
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

      <form
        className="composer"
        onSubmit={(e) => {
          e.preventDefault()
          void send()
        }}
      >
        <textarea
          ref={input}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={onKeyDown}
          placeholder={model ? 'Message Archer…' : 'Set a model in Settings first'}
          rows={1}
          autoFocus
          aria-label="Message"
        />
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
    </section>
  )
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
    return (
      <div className="msg user">
        <div className="bubble">{m.content}</div>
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
          {m.tool_calls.map((c) => (
            <ToolCallView key={c.id} call={c} result={results.get(c.id)} running={busy && !results.has(c.id)} />
          ))}
        </div>
      )}
    </div>
  )
}

const TOOL_LABELS: Record<string, [string, string]> = {
  // name: [label, argument to show]
  read_file: ['Read', 'path'],
  list_files: ['Listed', 'path'],
  create_note: ['Saved note', 'title'],
  search_notes: ['Searched notes', 'query'],
  web_fetch: ['Fetched', 'url'],
}

function ToolCallView({ call, result, running }: { call: api.ToolCall; result?: api.StoredMessage; running: boolean }) {
  const [label, key] = TOOL_LABELS[call.function.name] ?? [call.function.name, '']
  let args: Record<string, unknown> = {}
  try {
    args = JSON.parse(call.function.arguments || '{}')
  } catch {
    /* shown raw below */
  }
  const subject = typeof args[key] === 'string' ? (args[key] as string) : ''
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
