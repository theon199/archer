import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { useEffect, useState } from 'react'

/** `stt` and `tts` are null when ready, else what to set up. */
export type VoiceStatus = { stt: string | null; tts: string | null; hands_free: boolean; speak_replies: boolean }
export const voiceStatus = () => invoke<VoiceStatus>('voice_status')
/** `audio` is a base64 WAV. */
export const transcribe = (audio: string) => invoke<string>('transcribe', { audio })
/** Resolves to a data: URL. */
export const synthesize = (text: string) => invoke<string>('speak', { text })
export const wakeStatus = () => invoke<{ listening: boolean; error: string | null }>('wake_status')

export const NOT_SET_UP = 'Voice is not set up. Open Settings > Voice or run make setup.'

const RATE = 16000

/** A live microphone recording. `stop` resolves to a base64 16 kHz mono WAV, or null when cancelled or silent. */
export type Recording = { stop: () => Promise<string | null>; cancel: () => void; done: Promise<string | null> }

/**
 * Starts recording from the default microphone. With `handsFree`, it stops on its
 * own after about 1.2 s of silence following speech, gives up after 8 s without
 * speech, and never runs past 60 s.
 */
export async function startRecording(handsFree: boolean): Promise<Recording> {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } })
  const ctx = new AudioContext()
  const source = ctx.createMediaStreamSource(stream)
  // ponytail: ScriptProcessor is deprecated but needs no worklet file; switch to AudioWorklet if it is ever removed.
  const node = ctx.createScriptProcessor(4096, 1, 1)
  const chunks: Float32Array[] = []
  const started = performance.now()
  let heard = false
  let lastVoice = started
  let finish: (v: string | null) => void = () => {}
  const done = new Promise<string | null>((r) => (finish = r))
  let closed = false

  const close = () => {
    if (closed) return false
    closed = true
    node.disconnect()
    source.disconnect()
    stream.getTracks().forEach((t) => t.stop())
    void ctx.close()
    return true
  }
  const stop = async () => {
    if (!close()) return done
    const wav = heard || !handsFree ? encodeWav(chunks, ctx.sampleRate) : null
    finish(wav)
    return wav
  }
  const cancel = () => {
    if (close()) finish(null)
  }

  node.onaudioprocess = (e) => {
    const data = new Float32Array(e.inputBuffer.getChannelData(0))
    chunks.push(data)
    const now = performance.now()
    let sum = 0
    for (const s of data) sum += s * s
    // ponytail: fixed RMS threshold; make it a setting if noisy rooms trip it.
    if (Math.sqrt(sum / data.length) > 0.02) {
      heard = true
      lastVoice = now
    }
    if (now - started > 60_000) void stop()
    else if (handsFree && heard && now - lastVoice > 1200) void stop()
    else if (handsFree && !heard && now - started > 8000) cancel()
  }
  source.connect(node)
  node.connect(ctx.destination)
  return { stop, cancel, done }
}

/** Downmixed samples at `rate`, resampled to 16 kHz 16-bit PCM in a WAV, as base64. */
function encodeWav(chunks: Float32Array[], rate: number): string {
  const total = chunks.reduce((n, c) => n + c.length, 0)
  const input = new Float32Array(total)
  let at = 0
  for (const c of chunks) {
    input.set(c, at)
    at += c.length
  }
  const ratio = rate / RATE
  const count = Math.floor(total / ratio)
  const buf = new DataView(new ArrayBuffer(44 + count * 2))
  const text = (o: number, s: string) => [...s].forEach((ch, i) => buf.setUint8(o + i, ch.charCodeAt(0)))
  text(0, 'RIFF')
  buf.setUint32(4, 36 + count * 2, true)
  text(8, 'WAVE')
  text(12, 'fmt ')
  buf.setUint32(16, 16, true)
  buf.setUint16(20, 1, true)
  buf.setUint16(22, 1, true)
  buf.setUint32(24, RATE, true)
  buf.setUint32(28, RATE * 2, true)
  buf.setUint16(32, 2, true)
  buf.setUint16(34, 16, true)
  text(36, 'data')
  buf.setUint32(40, count * 2, true)
  for (let i = 0; i < count; i++) {
    // Average the source samples that fall into this output sample.
    const from = Math.floor(i * ratio)
    const to = Math.max(from + 1, Math.floor((i + 1) * ratio))
    let sum = 0
    for (let j = from; j < to && j < total; j++) sum += input[j]
    const v = Math.max(-1, Math.min(1, sum / (to - from)))
    buf.setInt16(44 + i * 2, v < 0 ? v * 0x8000 : v * 0x7fff, true)
  }
  const bytes = new Uint8Array(buf.buffer)
  let binary = ''
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return btoa(binary)
}

let current: HTMLAudioElement | null = null

export function playAudio(url: string): Promise<void> {
  current?.pause()
  const audio = new Audio(url)
  current = audio
  return new Promise((resolve) => {
    audio.onended = () => resolve()
    audio.onerror = () => resolve()
    audio.play().catch(() => resolve())
  })
}

export function stopAudio() {
  current?.pause()
  current = null
}

/** Reply text worth reading aloud: no code blocks, links or Markdown marks. */
export function speakable(markdown: string): string {
  return markdown
    .replace(/```[\s\S]*?```/g, ' (code omitted) ')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/^[#>\-*+\s]+/gm, '')
    .replace(/[*_~|]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
}

/** Speaks `text` and resolves when playback ends. */
export async function speak(text: string): Promise<void> {
  const say = speakable(text)
  if (!say) return
  await playAudio(await synthesize(say))
}

/** Speaks a reply only when spoken replies are set up and turned on. */
export async function speakReply(text: string): Promise<void> {
  const s = await voiceStatus().catch(() => null)
  if (!s || s.tts !== null || !s.speak_replies) return
  await speak(text).catch(() => {})
}

/** Follows the wake word listener: calls `onWake` on each detection. */
export function useWakeWord(onWake: () => void): { listening: boolean; error: string | null } {
  const [listening, setListening] = useState(false)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    let alive = true
    wakeStatus().then((s) => alive && (setListening(s.listening), setError(s.error)), () => {})
    const subs = [
      listen<boolean>('wake-listening', (e) => {
        setListening(e.payload)
        if (!e.payload) wakeStatus().then((s) => alive && setError(s.error), () => {})
      }),
      listen<number>('wake-word', () => onWake()),
    ]
    return () => {
      alive = false
      subs.forEach((p) => void p.then((un) => un()))
    }
  }, [onWake])
  return { listening, error }
}
