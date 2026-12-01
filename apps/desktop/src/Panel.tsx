import { useEffect, type ReactNode } from 'react'

/** Modal sheet used by Settings, Memory and Journal. Esc or a click outside closes it. */
export default function Panel(props: { title: string; onClose: () => void; wide?: boolean; children: ReactNode }) {
  const { onClose } = props
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className={`panel ${props.wide ? 'wide' : ''}`} role="dialog" aria-label={props.title}>
        <header className="panel-head">
          <h2>{props.title}</h2>
          <button type="button" className="icon-btn" onClick={onClose} aria-label={`Close ${props.title}`}>
            ✕
          </button>
        </header>
        {props.children}
      </div>
    </div>
  )
}
