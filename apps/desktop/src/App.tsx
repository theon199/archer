import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'

type AppInfo = { core_version: string }

export default function App() {
  const [info, setInfo] = useState<AppInfo | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    invoke<AppInfo>('app_info').then(setInfo, (e) => setError(String(e)))
  }, [])

  return (
    <main className="shell">
      <h1>Archer</h1>
      <p className="muted">
        {error ? `Core unreachable: ${error}` : info ? `Core v${info.core_version}` : 'Connecting to core…'}
      </p>
    </main>
  )
}
