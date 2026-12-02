import { X } from 'lucide-react'
import { motion } from 'motion/react'
import { useEffect, type ReactNode } from 'react'
import { spring } from './prefs.ts'

/** Modal layers open right now; read by the preview pane. */
export let modals = 0

/** Esc closes, and the native preview webview (drawn above the page) hides while any modal layer is open. */
export function useModalLayer(onClose: () => void) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    modals += 1
    window.dispatchEvent(new Event('archer-modal'))
    return () => {
      window.removeEventListener('keydown', onKey)
      modals -= 1
      window.dispatchEvent(new Event('archer-modal'))
    }
  }, [onClose])
}

/** Frosted modal sheet. `bare` drops the standard header so the caller lays out its own (Settings). */
export default function Panel(props: { title: string; onClose: () => void; wide?: boolean; className?: string; bare?: boolean; children: ReactNode }) {
  useModalLayer(props.onClose)
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <motion.div
        className={`panel ${props.wide ? 'wide' : ''} ${props.className ?? ''}`}
        role="dialog"
        aria-label={props.title}
        initial={{ opacity: 0, y: 8, scale: 0.98 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        transition={spring}
      >
        {!props.bare && (
          <header className="panel-head">
            <h2>{props.title}</h2>
            <CloseButton label={props.title} onClose={props.onClose} />
          </header>
        )}
        {props.children}
      </motion.div>
    </div>
  )
}

export function CloseButton({ label, onClose }: { label: string; onClose: () => void }) {
  return (
    <button type="button" className="icon-btn small" onClick={onClose} aria-label={`Close ${label}`}>
      <X size={15} strokeWidth={1.5} />
    </button>
  )
}
