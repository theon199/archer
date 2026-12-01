import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react'
import * as api from './api.ts'
import Markdown from './Markdown.tsx'

type UiMessage = api.StoredMessage & { streaming?: boolean }

type Props = {
  /** Conversation to open; null starts a new one. */
  initialId: number | null
  model: string
  onCreated: (c: api.Conversation) => void
  onActivity: () => void
}

const PENDING_ID = -1

export default function Chat({ initialId, model, onCreated, onActivity }: Props) {
  const [conversationId, setConversationId] = useState(initialId)
  const [messages, setMessages] = useState<UiMessage[]>([])
  const [requestId, setRequestId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  const scroller = useRef<HTMLDivElement>(null)
  const stickToBottom = useRef(true)
  const input = useRef<HTMLTextAreaElement>(null)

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

  async function runTurn(id: number, regenerate: boolean) {
    const rid = crypto.randomUUID()
    setRequestId(rid)
    setError(null)
    stickToBottom.current = true
    setMessages((m) => [
      ...m,
      { id: PENDING_ID, role: 'assistant', content: '', reasoning: '', created_at: Date.now(), streaming: true },
    ])

    // Deltas arrive faster than frames; batch them into one render per frame.
    let pending = { content: '', reasoning: '' }
    let frame = 0
    const flush = () => {
      frame = 0
      const add = pending
      pending = { content: '', reasoning: '' }
      setMessages((m) =>
        m.map((x) =>
          x.id === PENDING_ID ? { ...x, content: x.content + add.content, reasoning: x.reasoning + add.reasoning } : x,
        ),
      )
    }

    try {
      const result = await api.generate(rid, id, regenerate, (d) => {
        pending[d.kind] += d.text
        frame ||= requestAnimationFrame(flush)
      })
      cancelAnimationFrame(frame)
      setMessages((m) => {
        const rest = m.filter((x) => x.id !== PENDING_ID)
        return result.message ? [...rest, result.message] : rest
      })
      if (result.error) setError(result.error)
    } catch (e) {
      cancelAnimationFrame(frame)
      setMessages((m) => m.filter((x) => x.id !== PENDING_ID))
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
    setMessages((m) => (m.at(-1)?.role === 'assistant' ? m.slice(0, -1) : m))
    void runTurn(conversationId, true)
  }

  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void send()
    }
  }

  const last = messages.at(-1)
  const canRegenerate = !requestId && conversationId !== null && last !== undefined && last.id !== PENDING_ID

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
          {messages.map((m) => (
            <MessageView key={m.id} message={m} />
          ))}
          {error && (
            <div className="turn-error" role="alert">
              <span>{error}</span>
            </div>
          )}
          {canRegenerate && (
            <div className="turn-actions">
              <button className="btn ghost small-btn" onClick={regenerate}>
                {last.role === 'assistant' ? 'Regenerate' : 'Retry'}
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
        {requestId ? (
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

function MessageView({ message: m }: { message: UiMessage }) {
  if (m.role === 'user') {
    return (
      <div className="msg user">
        <div className="bubble">{m.content}</div>
      </div>
    )
  }
  const thinking = m.streaming && !m.content
  return (
    <div className="msg assistant">
      {m.reasoning && (
        <details className="reasoning" open={thinking}>
          <summary>{thinking ? 'Thinking…' : 'Thoughts'}</summary>
          <div className="reasoning-body">{m.reasoning}</div>
        </details>
      )}
      {m.content ? <Markdown text={m.content} /> : m.streaming && !m.reasoning && <span className="typing" aria-label="Waiting for reply" />}
    </div>
  )
}
