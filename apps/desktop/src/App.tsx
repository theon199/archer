import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useState } from 'react'
import Settings, { type SettingsView } from './Settings.tsx'

export default function App() {
  const [settings, setSettings] = useState<SettingsView | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [open, setOpen] = useState(false)

  useEffect(() => {
    invoke<SettingsView>('get_settings').then(
      (s) => {
        setSettings(s)
        if (!s.model) setOpen(true) // first run: nothing to chat with yet
      },
      (e) => setError(String(e)),
    )
  }, [])

  const close = useCallback(() => setOpen(false), [])

  return (
    <div className="app">
      <header className="topbar" data-tauri-drag-region>
        <span className="brand">Archer</span>
        <button className="icon-btn" onClick={() => setOpen(true)} aria-label="Open settings" disabled={!settings}>
          <GearIcon />
        </button>
      </header>

      <main className="empty">
        {error ? (
          <p className="status error">{error}</p>
        ) : settings?.model ? (
          <>
            <h1>{settings.model}</h1>
            <p className="muted">{settings.base_url}</p>
            <p className="muted small">Chat arrives in the next phase.</p>
          </>
        ) : (
          <p className="muted">Set a backend in Settings to get started.</p>
        )}
      </main>

      {open && settings && (
        <Settings
          initial={settings}
          onSaved={(s) => {
            setSettings(s)
            setOpen(false)
          }}
          onClose={close}
        />
      )}
    </div>
  )
}

function GearIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </svg>
  )
}
