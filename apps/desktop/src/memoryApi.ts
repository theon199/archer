import { invoke } from '@tauri-apps/api/core'
import type { Memory } from './api.ts'

export const categories = ['About Me', 'Preferences', 'Projects', 'Decisions', 'People', 'Goals', 'Workflows', 'Knowledge', 'Experiences'] as const

export type Draft = {
  content: string
  category: string
  tags: string[]
  entities: string[]
  subject: string
  predicate: string
  value: string
  scope: string | null
  pinned: boolean
  source_message_id: number | null
  replaces: number | null
}
export type LearningStatus = { queued: number; conversations: number; retrying: number }
export type Rating = -1 | 0 | 1
export type Fact = Memory & Draft & {
  layer: 'episodic' | 'semantic' | 'procedural'
  strength: number
  rating: Rating
  confirmed_at: number
  evidence_count: number
  superseded_by: number | null
}

export const list = () => invoke<Fact[]>('list_memories')
export const save = (id: number | null, draft: Draft, approve: boolean) =>
  invoke<void>('save_fact', { id, draft, approve })
export const history = (id: number) => invoke<string[]>('memory_history', { id })
export const source = (id: number) => invoke<string | null>('memory_source', { id })
export const merge = (keep: number, remove: number) => invoke<void>('merge_memories', { keep, remove })
export const importChat = (conversationId: number) => invoke<number>('import_memories', { conversationId })
export const approvalOnly = () => invoke<boolean>('memory_preferences')
export const setApprovalOnly = (approvalOnly: boolean) => invoke<void>('set_memory_preferences', { approvalOnly })

export const learningStatus = () => invoke<LearningStatus>('learning_status')
export const consolidateNow = () => invoke<void>('consolidate_now')
export const rate = (id: number, rating: Rating) => invoke<void>('rate_memory', { id, rating })
