import { useEffect, useState } from 'react'
import * as api from './api.ts'
import Panel from './Panel.tsx'

const time = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

type Row = { kind: 'call'; entry: api.JournalEntry } | { kind: 'decision'; decision: api.Decision }
const at = (r: Row) => (r.kind === 'call' ? r.entry.created_at : r.decision.created_at)

/** Every tool call the assistant made and every approval decision, newest first, with links back to their chats. */
export default function Journal({ onClose, onOpen }: { onClose: () => void; onOpen: (conversationId: number) => void }) {
  const [rows, setRows] = useState<Row[] | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    Promise.all([api.journal(300), api.decisions(300)]).then(([calls, decisions]) => {
      const all: Row[] = [
        ...calls.map((entry) => ({ kind: 'call' as const, entry })),
        ...decisions.map((decision) => ({ kind: 'decision' as const, decision })),
      ]
      // Decisions are saved as they happen, tool calls when the turn ends; on a tie the decision came first.
      setRows(all.sort((a, b) => at(b) - at(a) || (a.kind === 'call' ? -1 : 1)))
    }, (e) => setError(String(e)))
  }, [])

  return (
    <Panel title="Action journal" onClose={onClose} wide>
      <div className="panel-body">
        <p className="muted small-text">
          Actions the assistant took and every approval decision, from chats you still have. Deleting a chat removes its
          entries.
        </p>
        {error && <p className="status error flush">{error}</p>}
        {rows?.length === 0 && <p className="muted small-text">No actions yet.</p>}
        <ul className="journal">
          {rows?.map((row, i) => {
            if (row.kind === 'decision') return <DecisionRow key={`d-${i}`} d={row.decision} onOpen={onOpen} />
            const e = row.entry
            const { label, subject } = api.describeCall(e.call)
            const state = e.result === null ? 'stopped' : e.result.startsWith('Error: ') ? 'failed' : 'done'
            return (
              <li key={`${e.created_at}-${e.call.id}-${i}`}>
                <details className={`tool-call ${state}`}>
                  <summary>
                    <span className="tool-dot" aria-hidden />
                    <span className="tool-label">{label}</span>
                    {subject && <span className="tool-subject" title={subject}>{subject}</span>}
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

function DecisionRow({ d, onOpen }: { d: api.Decision; onOpen: (conversationId: number) => void }) {
  const refused = /^(denied|refused|not answered)/.test(d.decision)
  return (
    <li className={`decision ${refused ? 'failed' : 'done'}`}>
      <span className="tool-dot" aria-hidden />
      <span className="decision-text">{d.decision}</span>
      <span className="tool-subject" title={d.subject}>
        {d.tool}: {d.subject}
      </span>
      <span className="journal-time">{time.format(d.created_at)}</span>
      {d.conversation_id !== null && (
        <button className="btn ghost small-btn" onClick={() => onOpen(d.conversation_id!)}>
          Open chat
        </button>
      )}
    </li>
  )
}
