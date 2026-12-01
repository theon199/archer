import { useEffect, useState } from 'react'
import * as api from './api.ts'
import Panel from './Panel.tsx'

const time = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

/** Every tool call the assistant made, newest first, with a link back to its chat. */
export default function Journal({ onClose, onOpen }: { onClose: () => void; onOpen: (conversationId: number) => void }) {
  const [entries, setEntries] = useState<api.JournalEntry[] | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    api.journal(300).then(setEntries, (e) => setError(String(e)))
  }, [])

  return (
    <Panel title="Action journal" onClose={onClose} wide>
      <div className="panel-body">
        <p className="muted small-text">Actions the assistant took, from chats you still have. Deleting a chat removes its entries.</p>
        {error && <p className="status error flush">{error}</p>}
        {entries?.length === 0 && <p className="muted small-text">No actions yet.</p>}
        <ul className="journal">
          {entries?.map((e, i) => {
            const { label, subject } = api.describeCall(e.call)
            const state = e.result === null ? 'stopped' : e.result.startsWith('Error: ') ? 'failed' : 'done'
            return (
              <li key={`${e.created_at}-${e.call.id}-${i}`}>
                <details className={`tool-call ${state}`}>
                  <summary>
                    <span className="tool-dot" aria-hidden />
                    <span className="tool-label">{label}</span>
                    {subject && <span className="tool-subject">{subject}</span>}
                    <span className="journal-time">{time.format(e.created_at)}</span>
                  </summary>
                  <div className="tool-body">
                    <div className="tool-section">Arguments</div>
                    <pre>{e.call.function.arguments || '{}'}</pre>
                    <div className="tool-section">Result</div>
                    <pre>{e.result ?? 'No result: the turn was stopped before this ran.'}</pre>
                    <button className="btn ghost small-btn journal-link" onClick={() => onOpen(e.conversation_id)}>
                      Open “{e.conversation_title}”
                    </button>
                  </div>
                </details>
              </li>
            )
          })}
        </ul>
      </div>
    </Panel>
  )
}
