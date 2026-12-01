import { Channel, invoke } from '@tauri-apps/api/core'

export type Role = 'system' | 'user' | 'assistant'
export type Conversation = { id: number; title: string; updated_at: number }
export type StoredMessage = { id: number; role: Role; content: string; reasoning: string; created_at: number }
export type Delta = { kind: 'content' | 'reasoning'; text: string }
export type TurnResult = { message: StoredMessage | null; error: string | null; stopped: boolean }

export const listConversations = () => invoke<Conversation[]>('list_conversations')
export const getMessages = (conversationId: number) => invoke<StoredMessage[]>('get_messages', { conversationId })
export const deleteConversation = (conversationId: number) => invoke<void>('delete_conversation', { conversationId })
export const sendMessage = (conversationId: number | null, content: string) =>
  invoke<{ conversation: Conversation; message: StoredMessage }>('send_message', { conversationId, content })
export const stopGeneration = (requestId: string) => invoke<void>('stop_generation', { requestId })

export function generate(
  requestId: string,
  conversationId: number,
  regenerate: boolean,
  onDelta: (d: Delta) => void,
): Promise<TurnResult> {
  const channel = new Channel<Delta>()
  channel.onmessage = onDelta
  return invoke<TurnResult>('generate', { requestId, conversationId, regenerate, onDelta: channel })
}
