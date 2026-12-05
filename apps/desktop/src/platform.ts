import { useEffect, useState } from 'react'

/** Set by the Tauri CLI at build time: `ios` for the iPhone/iPad build. Use it to switch features off, never for layout. */
export const MOBILE = ['ios', 'android'].includes(import.meta.env.TAURI_ENV_PLATFORM ?? '')

/** Must match the `max-width` breakpoint in index.css. */
const NARROW = '(max-width: 599px), (max-width: 799px) and (max-height: 599px) and (pointer: coarse)'

/** True while the window wants the drawer layout (a phone held upright, the iPhone Duo folded). Layout follows the window, which changes as the Duo folds or the app rotates. */
export function useNarrow() {
  const [narrow, setNarrow] = useState(() => matchMedia(NARROW).matches)
  useEffect(() => {
    const m = matchMedia(NARROW)
    const update = () => setNarrow(m.matches)
    m.addEventListener('change', update)
    return () => m.removeEventListener('change', update)
  }, [])
  return narrow
}
