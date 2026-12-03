import { Command, defaultFilter } from 'cmdk'
import {
  ArrowLeft, BookText, BowArrow, Brain, Box, CalendarClock, Check, CornerDownLeft, Download, MessageSquare, PanelLeft, Search, Settings, SquarePen,
  SquareTerminal,
} from 'lucide-react'
import { motion } from 'motion/react'
import { useEffect, useState, type ReactNode } from 'react'
import * as api from './api.ts'
import { useModalLayer } from './Panel.tsx'
import { spring } from './prefs.ts'
import type { PanelName } from './Sidebar.tsx'

const ICON = { size: 15, strokeWidth: 1.5 }

/** ⌘K: instant actions, model switching and jumping to a chat. */
/** Exact substring hits (a chat title containing "gta") rank above fuzzy letter matches, which still show below them. */
function rank(value: string, search: string, keywords?: string[]) {
  return value.toLowerCase().includes(search.toLowerCase()) ? 1 : defaultFilter(value, search, keywords) * 0.5
}

export default function CommandPalette(props: {
  onClose: () => void
  onNewChat: () => void
  onPanel: (p: PanelName) => void
  onToggleSidebar: () => void
  onToggleTerminal: () => void
  conversations: api.Conversation[]
  onOpenChat: (id: number) => void
  model: string
  onModel: (m: string) => void
  /** Open straight on the model list (the composer's model badge). */
  startOnModels?: boolean
}) {
  const { onClose } = props
  useModalLayer(onClose)
  const [page, setPage] = useState<'root' | 'models'>(props.startOnModels ? 'models' : 'root')
  const [search, setSearch] = useState('')
  const [models, setModels] = useState<string[] | null>(null)
  const [modelError, setModelError] = useState<string | null>(null)

  useEffect(() => {
    if (page !== 'models' || models !== null) return
    api.listModels().then(setModels, (e) => {
      setModels([])
      setModelError(String(e))
    })
  }, [page, models])

  const run = (f: () => void) => () => {
    onClose()
    f()
  }

  const chatGroup = props.conversations.length > 0 && (
    <Command.Group heading="Chats">
      {/* ponytail: first 50 by recency; the sidebar search covers message text. */}
      {props.conversations.slice(0, 50).map((c) => (
        <Item key={c.id} value={`chat-${c.id} ${c.title}`} icon={<MessageSquare {...ICON} />} label={c.title} onSelect={run(() => props.onOpenChat(c.id))} />
      ))}
    </Command.Group>
  )

  return (
    <div className="palette-overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <motion.div className="palette" initial={{ opacity: 0, y: -6, scale: 0.98 }} animate={{ opacity: 1, y: 0, scale: 1 }} transition={spring}>
        <Command
          label="Command palette"
          loop
          filter={rank}
          onKeyDown={(e) => {
            if (page === 'models' && e.key === 'Backspace' && !search) {
              e.preventDefault()
              setPage('root')
            }
          }}
        >
          <div className="palette-input">
            {page === 'models' ? <ArrowLeft {...ICON} /> : <Search {...ICON} />}
            <Command.Input
              autoFocus
              value={search}
              onValueChange={setSearch}
              placeholder={page === 'models' ? 'Switch model…' : 'Type a command or search chats…'}
            />
          </div>
          <Command.List>
            <Command.Empty>{page === 'models' && models === null ? 'Loading models…' : modelError && page === 'models' ? modelError : 'Nothing matches.'}</Command.Empty>
            {page === 'root' ? (
              <>
                {/* While searching, chats come first: cmdk scores items but keeps groups in source order. */}
                {search && chatGroup}
                <Command.Group heading="Actions">
                  <Item icon={<SquarePen {...ICON} />} label="New chat" kbd="⌘N" onSelect={run(props.onNewChat)} />
                  <Item icon={<Settings {...ICON} />} label="Open settings" kbd="⌘," onSelect={run(() => props.onPanel('settings'))} />
                  <Item icon={<PanelLeft {...ICON} />} label="Toggle sidebar" kbd="⌘B" onSelect={run(props.onToggleSidebar)} />
                  <Item
                    icon={<Box {...ICON} />}
                    label="Switch model"
                    meta={props.model}
                    onSelect={() => {
                      setSearch('')
                      setPage('models')
                    }}
                  />
                  <Item icon={<SquareTerminal {...ICON} />} label="Toggle terminal" kbd="⌃`" onSelect={run(props.onToggleTerminal)} />
                </Command.Group>
                <Command.Group heading="Workspace">
                  <Item icon={<Brain {...ICON} />} label="Memory" onSelect={run(() => props.onPanel('memory'))} />
                  <Item icon={<BookText {...ICON} />} label="Journal" onSelect={run(() => props.onPanel('journal'))} />
                  <Item icon={<CalendarClock {...ICON} />} label="Schedules" onSelect={run(() => props.onPanel('schedules'))} />
                  <Item icon={<BowArrow {...ICON} />} label="Quiver" value="Quiver skills" meta="skills" onSelect={run(() => props.onPanel('skills'))} />
                  <Item icon={<Download {...ICON} />} label="Export chats" onSelect={run(() => props.onPanel('export'))} />
                </Command.Group>
                {!search && chatGroup}
              </>
            ) : (
              <Command.Group heading="Models">
                {(models ?? []).map((m) => (
                  <Item
                    key={m}
                    value={m}
                    icon={m === props.model ? <Check {...ICON} /> : <Box {...ICON} />}
                    label={m}
                    mono
                    onSelect={run(() => props.onModel(m))}
                  />
                ))}
              </Command.Group>
            )}
          </Command.List>
          <div className="palette-foot">
            <span>
              <CornerDownLeft size={12} strokeWidth={1.5} /> Select
            </span>
            <span>
              <kbd className="kbd">↑↓</kbd> Move
            </span>
            {page === 'models' && (
              <span>
                <kbd className="kbd">⌫</kbd> Back
              </span>
            )}
            <span className="ml-auto">
              <kbd className="kbd">esc</kbd> Close
            </span>
          </div>
        </Command>
      </motion.div>
    </div>
  )
}

function Item(props: { icon: ReactNode; label: string; value?: string; kbd?: string; meta?: string; mono?: boolean; onSelect: () => void }) {
  return (
    <Command.Item value={props.value ?? props.label} onSelect={props.onSelect}>
      {props.icon}
      <span className={`item-text ${props.mono ? 'mono text-[12.5px]' : ''}`}>{props.label}</span>
      {props.meta && <span className="item-meta">{props.meta}</span>}
      {props.kbd && <kbd className="kbd">{props.kbd}</kbd>}
    </Command.Item>
  )
}
