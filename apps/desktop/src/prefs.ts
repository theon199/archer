/** Appearance preferences: UI-only, so they live in this webview's storage, not the settings file. */
export type Prefs = { sidebarOpen: boolean; fontSize: number; tokenRate: boolean }

const KEY = 'archer.appearance'
export const FONT_SIZES = [13.5, 14.5, 15.5, 16.5]
const DEFAULTS: Prefs = { sidebarOpen: true, fontSize: 14.5, tokenRate: true }

export function loadPrefs(): Prefs {
  try {
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? '{}') }
  } catch {
    return DEFAULTS
  }
}

export function savePrefs(p: Prefs) {
  try {
    localStorage.setItem(KEY, JSON.stringify(p))
  } catch {
    /* storage blocked: the choice lasts for this session */
  }
  applyPrefs(p)
}

export function applyPrefs(p: Prefs) {
  document.documentElement.style.setProperty('--chat-font-size', `${p.fontSize}px`)
}

/** The standard spring from DESIGN.md. */
export const spring = { type: 'spring', stiffness: 420, damping: 32, mass: 0.8 } as const
