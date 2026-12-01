import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import * as api from './api.ts'
import { modals } from './Panel.tsx'

/**
 * Side pane for the preview webview. The page itself is a native child webview
 * drawn over the placeholder below, so this reports the placeholder's position
 * whenever it moves, and hides it while a modal panel is open.
 */
export default function PreviewPane({ url }: { url: string }) {
  const slot = useRef<HTMLDivElement>(null)
  const [obscured, setObscured] = useState(modals > 0)
  useEffect(() => {
    const on = () => setObscured(modals > 0)
    window.addEventListener('archer-modal', on)
    return () => window.removeEventListener('archer-modal', on)
  }, [])
  const [address, setAddress] = useState(url)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => setAddress(url), [url])

  useLayoutEffect(() => {
    const el = slot.current
    if (!el) return
    const report = () => {
      const r = el.getBoundingClientRect()
      const hide = obscured || r.width < 1 || r.height < 1
      void api.previewBounds(r.left, r.top, hide ? 0 : r.width, hide ? 0 : r.height).catch(() => {})
    }
    report()
    const observer = new ResizeObserver(report)
    observer.observe(el)
    window.addEventListener('resize', report)
    return () => {
      observer.disconnect()
      window.removeEventListener('resize', report)
    }
  }, [obscured, url])

  async function go(target: string) {
    setError(null)
    try {
      await api.previewOpen(target)
    } catch (e) {
      setError(String(e))
    }
  }

  return (
    <aside className="preview-pane" aria-label="Preview">
      <form
        className="preview-bar"
        onSubmit={(e) => {
          e.preventDefault()
          if (address.trim()) void go(address.trim())
        }}
      >
        <input
          className="text-input"
          value={address}
          onChange={(e) => setAddress(e.target.value)}
          aria-label="Preview address"
          placeholder="http://localhost:5173 or /path/to/page.html"
        />
        <button type="button" className="icon-btn small" onClick={() => void api.previewReload()} aria-label="Reload" title="Reload">
          ↻
        </button>
        <button type="button" className="icon-btn small" onClick={() => void api.previewClose()} aria-label="Close preview" title="Close">
          ✕
        </button>
      </form>
      {error && <p className="status error preview-error">{error}</p>}
      <div className="preview-slot" ref={slot} />
    </aside>
  )
}
