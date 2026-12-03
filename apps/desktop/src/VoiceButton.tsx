import { Mic } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { NOT_SET_UP, type Recording, startRecording, stopAudio, transcribe, voiceStatus } from './voice.ts'

type Props = {
  onTranscript: (text: string) => void
  /** The model is answering: no recording. */
  busy: boolean
  /** Start listening now (wake word, or hands-free after a reply). */
  armed: boolean
  onArmedHandled: () => void
}

/** Push-to-talk mic: click to talk, click again to send, Escape cancels. */
export default function VoiceButton({ onTranscript, busy, armed, onArmedHandled }: Props) {
  const [setupNote, setSetupNote] = useState<string | null>(null)
  const [handsFree, setHandsFree] = useState(false)
  const [state, setState] = useState<'idle' | 'listening' | 'transcribing'>('idle')
  const [error, setError] = useState<string | null>(null)
  // A voice hint is a toast, not a fixture: it fades after a few seconds so it stops covering the composer.
  useEffect(() => {
    if (!error) return
    const t = setTimeout(() => setError(null), 6000)
    return () => clearTimeout(t)
  }, [error])
  const rec = useRef<Recording | null>(null)
  // The latest callback, since a recording can outlive the render that started it.
  const deliver = useRef(onTranscript)
  deliver.current = onTranscript

  useEffect(() => {
    voiceStatus().then((s) => {
      setSetupNote(s.stt)
      setHandsFree(s.hands_free)
    }, () => setSetupNote(NOT_SET_UP))
  }, [])

  async function begin(auto: boolean) {
    if (rec.current || busy || setupNote) return
    setError(null)
    stopAudio()
    try {
      const r = await startRecording(auto || handsFree)
      rec.current = r
      setState('listening')
      void r.done.then((wav) => finish(wav))
    } catch (e) {
      setError(`Microphone unavailable: ${e instanceof Error ? e.message : String(e)}`)
    }
  }

  async function finish(wav: string | null) {
    rec.current = null
    if (!wav) return setState('idle')
    setState('transcribing')
    try {
      const text = (await transcribe(wav)).trim()
      if (text) deliver.current(text)
    } catch (e) {
      setError(String(e))
    } finally {
      setState('idle')
    }
  }

  useEffect(() => {
    if (!armed) return
    onArmedHandled()
    void begin(true)
  }, [armed])

  useEffect(() => {
    if (state !== 'listening') return
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && rec.current?.cancel()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [state])

  useEffect(() => () => rec.current?.cancel(), [])

  const label =
    setupNote ? NOT_SET_UP : state === 'listening' ? 'Listening. Click to send, Escape to cancel.' : state === 'transcribing' ? 'Transcribing…' : handsFree ? 'Talk (hands-free: stops when you pause)' : 'Talk (click again to send)'
  return (
    <span className="voice">
      <button
        type="button"
        className={`icon-btn mic-btn ${state}`}
        aria-label={label}
        title={error ?? label}
        aria-pressed={state === 'listening'}
        disabled={state === 'transcribing' || (busy && state === 'idle')}
        onClick={() => (setupNote ? setError(setupNote) : rec.current ? void rec.current.stop() : void begin(false))}
      >
        <Mic size={16} strokeWidth={1.5} />
        {state === 'listening' && <span className="mic-live" aria-hidden />}
      </button>
      {error && (
        <span className="voice-error small-text" role="alert">
          {error}
        </span>
      )}
    </span>
  )
}
