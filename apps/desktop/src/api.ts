import { Channel, invoke } from '@tauri-apps/api/core'

export type Role = 'system' | 'user' | 'assistant' | 'tool'
export type ToolCall = { id: string; type: string; function: { name: string; arguments: string } }
export type Conversation = { id: number; title: string; updated_at: number }
export type StoredMessage = {
  id: number
  role: Role
  content: string
  reasoning: string
  tool_calls: ToolCall[]
  tool_call_id: string | null
  created_at: number
}
export type AgentEvent =
  | { type: 'content'; text: string }
  | { type: 'reasoning'; text: string }
  | { type: 'tool_call'; call: ToolCall }
  | { type: 'tool_result'; id: string; output: string; is_error: boolean }
export type TurnResult = { messages: StoredMessage[]; error: string | null; stopped: boolean }

/** Failed tool results are saved with this prefix (see archer-core agent.rs). */
export const isToolError = (m: StoredMessage) => m.content.startsWith('Error: ')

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
  onEvent: (e: AgentEvent) => void,
): Promise<TurnResult> {
  const channel = new Channel<AgentEvent>()
  channel.onmessage = onEvent
  return invoke<TurnResult>('generate', { requestId, conversationId, regenerate, onEvent: channel })
}
