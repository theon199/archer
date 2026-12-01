import { FitAddon } from '@xterm/addon-fit'
import { Terminal } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import { listen } from '@tauri-apps/api/event'
import { useCallback, useEffect, useRef, useState } from 'react'
import * as api from './api.ts'

/** Numeric part of `shell-3` / `process-3`. */
const num = (id: string) => Number(id.slice(id.lastIndexOf('-') + 1))

/**
 * Collapsible terminal pane: shells the owner types into, plus a read-only tab
 * per background process the model started. Closing a tab only hides it unless
 * the owner picks Kill.
 */
export default function TerminalPane({ cwd, onCollapse }: { cwd: string | null; onCollapse: () => void }) {
  const [panes, setPanes] = useState<api.PaneInfo[] | null>(null)
  const [hidden, setHidden] = useState<string[]>([])
  const [active, setActive] = useState<string | null>(null)
  const [closing, setClosing] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const seen = useRef(new Set<string>())

  const refresh = useCallback(() => api.paneList().then(setPanes, (e) => setError(String(e))), [])

  const newShell = useCallback(async () => {
    try {
      const id = await api.shellOpen(cwd, 24, 80)
      await refresh()
      setActive(id)
    } catch (e) {
      setError(String(e))
    }
  }, [cwd, refresh])

  // New process tabs show up within a couple of seconds of the model starting them.
  useEffect(() => {
    void refresh()
    const t = setInterval(refresh, 2000)
    const off = listen('pane-exit', () => void refresh())
    return () => {
      clearInterval(t)
      void off.then((f) => f())
    }
  }, [refresh])

  const first = useRef(true)
  useEffect(() => {
    if (!panes) return
    if (first.current) {
      first.current = false
      if (panes.length === 0) void newShell()
    }
    const fresh = panes.filter((p) => !seen.current.has(p.id))
    fresh.forEach((p) => seen.current.add(p.id))
    if (fresh.length && !active) setActive(fresh[fresh.length - 1].id)
  }, [panes, active, newShell])

  const visible = (panes ?? []).filter((p) => !hidden.includes(p.id))
  const hiddenPanes = (panes ?? []).filter((p) => hidden.includes(p.id))
  const current = visible.find((p) => p.id === active) ?? visible[0]

  function hide(id: string) {
    setHidden((h) => [...h, id])
    setClosing(null)
    if (active === id) setActive(visible.find((p) => p.id !== id)?.id ?? null)
  }

  async function kill(p: api.PaneInfo) {
    try {
      await (p.kind === 'shell' ? api.shellKill(num(p.id)) : api.processKill(num(p.id)))
      if (p.kind === 'shell') hide(p.id)
      setClosing(null)
      void refresh()
    } catch (e) {
      setError(String(e))
    }
  }

  return (
    <section className="terminal-pane" aria-label="Terminal">
      <div className="terminal-tabs" role="tablist">
        {visible.map((p) => (
          <div key={p.id} className={`terminal-tab ${p.id === current?.id ? 'active' : ''} ${p.running ? '' : 'exited'}`}>
            <button role="tab" aria-selected={p.id === current?.id} className="terminal-tab-name" onClick={() => setActive(p.id)} title={p.title}>
              {p.kind === 'process' ? '⚙ ' : ''}
              {p.title}
            </button>
            {closing === p.id ? (
              <span className="terminal-close-choice">
                <button className="link-btn" onClick={() => hide(p.id)}>
                  Hide
                </button>
                {p.running && (
                  <button className="link-btn danger" onClick={() => void kill(p)}>
                    Kill
                  </button>
                )}
                <button className="link-btn" onClick={() => setClosing(null)} aria-label="Keep tab">
                  ✕
                </button>
              </span>
            ) : (
              <button className="terminal-tab-close" onClick={() => setClosing(p.id)} aria-label={`Close ${p.title}`}>
                ✕
              </button>
            )}
          </div>
        ))}
        <button className="icon-btn small" onClick={() => void newShell()} aria-label="New shell" title="New shell">
          +
        </button>
        {hiddenPanes.length > 0 && (
          <select
            className="terminal-hidden"
            value=""
            onChange={(e) => {
              const id = e.target.value
              setHidden((h) => h.filter((x) => x !== id))
              setActive(id)
            }}
            aria-label="Hidden tabs"
          >
            <option value="">Hidden ({hiddenPanes.length})</option>
            {hiddenPanes.map((p) => (
              <option key={p.id} value={p.id}>
                {p.title} {p.running ? '' : '(exited)'}
              </option>
            ))}
          </select>
        )}
        <span className="spacer" />
        {error && (
          <span className="terminal-error" title={error} onClick={() => setError(null)}>
            {error}
          </span>
        )}
        <button className="icon-btn small" onClick={onCollapse} aria-label="Collapse terminal" title="Collapse (Ctrl+`)">
          ▾
        </button>
      </div>
      <div className="terminal-body">{current && <XtermView key={current.id} pane={current} />}</div>
    </section>
  )
}

function XtermView({ pane }: { pane: api.PaneInfo }) {
  const box = useRef<HTMLDivElement>(null)
  const isShell = pane.kind === 'shell'

  useEffect(() => {
    const el = box.current
    if (!el) return
    const css = getComputedStyle(document.documentElement)
    const term = new Terminal({
      fontFamily: css.getPropertyValue('--mono'),
      fontSize: 12,
      cursorBlink: isShell,
      disableStdin: !isShell,
      convertEol: !isShell, // process logs are plain \n text
      scrollback: 5000,
      theme: { background: css.getPropertyValue('--code-bg').trim(), foreground: css.getPropertyValue('--fg').trim() },
    })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(el)
    const id = num(pane.id)
    const resize = () => {
      try {
        fit.fit()
      } catch {
        /* hidden or zero-size */
      }
    }
    resize()
    const observer = new ResizeObserver(resize)
    observer.observe(el)
    const cleanups: (() => void)[] = []

    if (isShell) {
      let live = false
      const early: string[] = []
      const off = listen<{ id: string; data: string }>('pane-output', (e) => {
        if (e.payload.id !== pane.id) return
        if (live) term.write(e.payload.data)
        else early.push(e.payload.data)
      })
      cleanups.push(() => void off.then((f) => f()))
      // Snapshot first, then output that arrived while it loaded.
      void api.shellSnapshot(id).then(
        (text) => {
          term.write(text)
          early.forEach((d) => term.write(d))
          live = true
        },
        () => (live = true),
      )
      const input = term.onData((d) => void api.shellWrite(id, d).catch(() => {}))
      const sized = term.onResize(({ rows, cols }) => void api.shellResize(id, rows, cols).catch(() => {}))
      void api.shellResize(id, term.rows, term.cols).catch(() => {})
      cleanups.push(() => input.dispose(), () => sized.dispose())
      term.focus()
    } else {
      let from = 0
      let stopped = false
      const poll = async () => {
        try {
          const out = await api.processOutput(id, from)
          if (stopped) return
          if (out.data) term.write(out.data)
          from = out.next
          if (!out.running) return term.write('\r\n\x1b[2m[process exited]\x1b[0m\r\n')
        } catch {
          return
        }
        if (!stopped) setTimeout(poll, 500)
      }
      void poll()
      cleanups.push(() => (stopped = true))
    }

    return () => {
      cleanups.forEach((f) => f())
      observer.disconnect()
      term.dispose()
    }
  }, [pane.id, isShell])

  return <div className="xterm-box" ref={box} />
}
