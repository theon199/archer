import { MotionConfig } from 'motion/react'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import App from './App.tsx'
import './index.css'
import { MOBILE } from './platform.ts'

// macOS draws the traffic lights over our own chrome (titleBarStyle: Overlay), so the layout leaves room for them.
// An iPhone's user agent also says "like Mac OS X", so the build-time flag decides first.
if (MOBILE) document.documentElement.dataset.platform = 'mobile'
else if (navigator.userAgent.includes('Mac')) document.documentElement.dataset.platform = 'mac'

// Fields marked spellCheck={false} hold URLs, model ids, keys and commands: stop iOS capitalising and autocorrecting them.
// Set on pointerdown too, because iOS reads them as the keyboard opens, before focusin.
const plainField = (e: Event) => {
  const el = e.target
  if ((el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) && el.spellcheck === false) {
    el.setAttribute('autocapitalize', 'off')
    el.setAttribute('autocorrect', 'off')
  }
}
document.addEventListener('pointerdown', plainField, true)
document.addEventListener('focusin', plainField)

// The on-screen keyboard shrinks the visual viewport but not the page, so the app sizes itself to what is visible
// (iOS would otherwise scroll the whole page up, header and all). Also follows rotation and the Duo folding.
const vv = window.visualViewport
if (vv) {
  const fit = () => {
    const root = document.documentElement
    root.style.setProperty('--app-h', `${Math.round(vv.height)}px`)
    root.classList.toggle('keyboard', window.innerHeight - vv.height > 120)
    if (window.scrollY) window.scrollTo(0, 0)
  }
  vv.addEventListener('resize', fit)
  vv.addEventListener('scroll', fit)
  fit()
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <MotionConfig reducedMotion="user">
      <App />
    </MotionConfig>
  </StrictMode>,
)
