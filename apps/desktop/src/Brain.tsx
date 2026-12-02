import { motion, useReducedMotion } from 'motion/react'
import { useEffect, useMemo, useState, type ReactNode } from 'react'

/** One memory (right) or dream (left) drawn as a neuron. `lit` = waiting on the owner. */
export type BrainItem = { key: string; text: string; lit: boolean; side: 'L' | 'R' }

type Pt = { x: number; y: number }
type Neuron = BrainItem & Pt
type Pulse = { id: number; a: Pt; b: Pt; cross: boolean }

// Top view, front at the top. viewBox units.
const W = 230
const H = 230
const MID = W / 2
const CY = H / 2
const GAP = 4
const HW = 84
const HH = 106
const MAX_PER_SIDE = 60

const sideSign = (s: 'L' | 'R') => (s === 'R' ? 1 : -1)

/** Widest point of a hemisphere at height `dy` (-1 front to 1 back): rounder at the back, like a real brain. */
const halfWidth = (dy: number) => HW * (1 + 0.12 * dy) * Math.cos(Math.asin(Math.max(-1, Math.min(1, dy)))) ** 0.85

/** Lumpy outline through `n` points, smoothed with Catmull-Rom, closed along the midline fissure. */
function hemisphere(s: 'L' | 'R'): string {
  const k = sideSign(s)
  const ph = s === 'R' ? 0.4 : 2.1
  const pts: Pt[] = []
  for (let i = 0; i <= 48; i++) {
    const t = -Math.PI / 2 + (Math.PI * i) / 48
    const wobble = 1 + 0.028 * Math.sin(7 * t + ph) + 0.018 * Math.sin(12 * t + ph * 2)
    pts.push({ x: MID + k * (GAP + halfWidth(Math.sin(t)) * wobble), y: CY + HH * Math.sin(t) * wobble })
  }
  let d = `M${pts[0].x},${pts[0].y}`
  for (let i = 0; i < pts.length - 1; i++) {
    const [p0, p1, p2, p3] = [pts[i - 1] ?? pts[i], pts[i], pts[i + 1], pts[i + 2] ?? pts[i + 1]]
    d += `C${p1.x + (p2.x - p0.x) / 6},${p1.y + (p2.y - p0.y) / 6} ${p2.x - (p3.x - p1.x) / 6},${p2.y - (p3.y - p1.y) / 6} ${p2.x},${p2.y}`
  }
  return `${d}Q${MID + k * (GAP + 7)},${CY} ${pts[0].x},${pts[0].y}Z`
}

/** Folds: wavy strokes from the fissure outward, clipped to the hemisphere, so it reads as cortex. */
function folds(s: 'L' | 'R'): string[] {
  const k = sideSign(s)
  return Array.from({ length: 12 }, (_, i) => {
    const y0 = CY - HH * 0.88 + i * ((HH * 1.76) / 11) + (s === 'R' ? 6 : 0)
    const reach = halfWidth((y0 - CY) / HH)
    const x0 = MID + k * (GAP + 3 + (i % 3) * 7)
    const x1 = MID + k * (GAP + reach * (0.62 + ((i * 37) % 9) / 24))
    const y1 = y0 + ((i % 3) - 1) * 9
    const bend = (i % 2 ? 1 : -1) * 9
    const third = (x1 - x0) / 3
    return `M${x0},${y0}C${x0 + third},${y0 + bend} ${x0 + 2 * third},${y1 - bend} ${x1},${y1}`
  })
}

/** Stable pseudo-random numbers from a key, so a neuron keeps its place between visits. */
function rng(key: string) {
  let h = 2166136261
  for (const c of key) h = Math.imul(h ^ c.charCodeAt(0), 16777619)
  return () => {
    h = Math.imul(h ^ (h >>> 15), 2246822507) ^ Math.imul(h ^ (h >>> 13), 3266489909)
    return ((h ^= h >>> 16) >>> 0) / 4294967296
  }
}

function placeIn(s: 'L' | 'R', rand: () => number): Pt {
  for (let tries = 0; tries < 40; tries++) {
    const dy = rand() * 1.7 - 0.85
    const u = rand() * HW
    if (u > 9 && u < halfWidth(dy) * 0.84) return { x: MID + sideSign(s) * (GAP + u), y: CY + dy * HH }
  }
  return { x: MID + sideSign(s) * HW * 0.45, y: CY }
}

/** Each neuron wired to its two nearest neighbours on the same side. ponytail: O(n²), fine at 60 per side. */
function wire(ns: Neuron[]): [Neuron, Neuron][] {
  const seen = new Set<string>()
  const out: [Neuron, Neuron][] = []
  for (const a of ns) {
    const near = ns
      .filter((b) => b !== a && b.side === a.side)
      .sort((p, q) => Math.hypot(p.x - a.x, p.y - a.y) - Math.hypot(q.x - a.x, q.y - a.y))
      .slice(0, 2)
    for (const b of near) {
      const id = [a.key, b.key].sort().join('|')
      if (!seen.has(id)) (seen.add(id), out.push([a, b]))
    }
  }
  return out
}

const CALLOSUM = [-30, -10, 10, 30].map((dy) => `M${MID - 22},${CY + dy}Q${MID},${CY + dy - 8} ${MID + 22},${CY + dy}`)

export default function Brain(props: {
  items: BrainItem[]
  /** The left half is dimmed until there are enough memories to dream. */
  asleep: boolean
  dreaming: boolean
  hover: string | null
  onHover: (key: string | null) => void
  onPick: (key: string) => void
  left: ReactNode
  right: ReactNode
  label: string
}) {
  const reduce = useReducedMotion()
  const outline = useMemo(() => ({ L: hemisphere('L'), R: hemisphere('R'), fL: folds('L'), fR: folds('R') }), [])

  const neurons = useMemo(() => {
    const per = { L: 0, R: 0 }
    return props.items.filter((i) => per[i.side]++ < MAX_PER_SIDE).map((i): Neuron => ({ ...i, ...placeIn(i.side, rng(i.key)) }))
  }, [props.items])
  const edges = useMemo(() => wire(neurons), [neurons])

  // Signals: an occasional spark along a connection, and a stream from memories to dreams while dreaming.
  const [pulses, setPulses] = useState<Pulse[]>([])
  useEffect(() => {
    if (reduce) return setPulses([])
    let id = 0
    const pick = <T,>(xs: T[]) => xs[Math.floor(Math.random() * xs.length)]
    const timer = setInterval(
      () => {
        let p: Pulse | null = null
        if (props.dreaming) {
          const from = pick(neurons.filter((n) => n.side === 'R')) ?? placeIn('R', Math.random)
          const to = pick(neurons.filter((n) => n.side === 'L')) ?? placeIn('L', Math.random)
          p = { id: ++id, a: from, b: to, cross: true }
        } else if (edges.length) {
          const [a, b] = pick(edges)
          p = Math.random() < 0.5 ? { id: ++id, a, b, cross: false } : { id: ++id, a: b, b: a, cross: false }
        }
        if (p) setPulses((ps) => [...ps.slice(-24), p])
      },
      props.dreaming ? 160 : 1400,
    )
    return () => clearInterval(timer)
  }, [reduce, props.dreaming, neurons, edges])

  const hovered = neurons.find((n) => n.key === props.hover)

  return (
    <div className={`brain-viz ${props.dreaming ? 'dreaming' : ''} ${props.asleep ? 'asleep' : ''}`}>
      <div className="brain-side left">{props.left}</div>
      <div className="brain-stage">
        <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label={props.label}>
          <defs>
            <radialGradient id="lobe" cx="50%" cy="45%" r="60%">
              <stop offset="0%" stopColor="#fff" stopOpacity="0.05" />
              <stop offset="100%" stopColor="#fff" stopOpacity="0.012" />
            </radialGradient>
            <clipPath id="clipL">
              <path d={outline.L} />
            </clipPath>
            <clipPath id="clipR">
              <path d={outline.R} />
            </clipPath>
          </defs>

          {(['L', 'R'] as const).map((s) => (
            <g key={s} className={`lobe lobe-${s}`}>
              <path className="lobe-fill" d={outline[s]} />
              <g clipPath={`url(#clip${s})`}>
                {(s === 'L' ? outline.fL : outline.fR).map((d) => (
                  <path key={d} className="fold" d={d} />
                ))}
              </g>
              <path className="lobe-edge" d={outline[s]} />
            </g>
          ))}
          {CALLOSUM.map((d) => (
            <path key={d} className="callosum" d={d} />
          ))}

          {edges.map(([a, b]) => (
            <line
              key={`${a.key}|${b.key}`}
              className={`synapse ${props.hover === a.key || props.hover === b.key ? 'hot' : ''}`}
              x1={a.x}
              y1={a.y}
              x2={b.x}
              y2={b.y}
            />
          ))}

          <g aria-hidden>
            {pulses.map((p) => (
              <motion.circle
                key={p.id}
                className={p.cross ? 'spark cross' : 'spark'}
                r={p.cross ? 1.8 : 1.5}
                initial={{ cx: p.a.x, cy: p.a.y, opacity: 0 }}
                animate={{ cx: p.b.x, cy: p.b.y, opacity: [0, 1, 1, 0] }}
                transition={{ duration: p.cross ? 0.9 : 1.1, ease: 'easeInOut' }}
                onAnimationComplete={() => setPulses((ps) => ps.filter((q) => q.id !== p.id))}
              />
            ))}
          </g>

          {neurons.map((n, i) => (
            <g
              key={n.key}
              className={`neuron ${n.lit ? 'lit' : ''} ${props.hover === n.key ? 'hot' : ''}`}
              onMouseEnter={() => props.onHover(n.key)}
              onMouseLeave={() => props.onHover(null)}
              onClick={() => props.onPick(n.key)}
            >
              {n.lit && <circle className="halo" cx={n.x} cy={n.y} r={7} />}
              <motion.circle
                className="soma"
                cx={n.x}
                cy={n.y}
                initial={{ r: 0 }}
                animate={{ r: props.hover === n.key ? 4.2 : n.lit ? 3.2 : 2.6 }}
                transition={{ type: 'spring', stiffness: 420, damping: 22, delay: Math.min(i * 0.012, 0.5) }}
              />
              <circle className="hit" cx={n.x} cy={n.y} r={9} />
            </g>
          ))}
          {hovered && <circle className="ring" cx={hovered.x} cy={hovered.y} r={7.5} />}
        </svg>
        {hovered && (
          <div
            className={`brain-tip ${hovered.side}`}
            style={{ left: `${(hovered.x / W) * 100}%`, top: `${(hovered.y / H) * 100}%` }}
            role="tooltip"
          >
            {hovered.text.length > 90 ? `${hovered.text.slice(0, 88).trimEnd()}…` : hovered.text}
          </div>
        )}
      </div>
      <div className="brain-side right">{props.right}</div>
    </div>
  )
}
