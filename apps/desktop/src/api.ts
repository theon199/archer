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

export type MemoryStatus = 'pending' | 'active'
export type Memory = { id: number; content: string; status: MemoryStatus; created_at: number }
export type JournalEntry = {
  conversation_id: number
  conversation_title: string
  created_at: number
  call: ToolCall
  result: string | null
}
export type McpStatus = { starting: boolean; servers: { name: string; tools: string[]; error: string | null }[] }

export const listMemories = () => invoke<Memory[]>('list_memories')
export const addMemory = (content: string) => invoke<Memory>('add_memory', { content })
export const updateMemory = (id: number, content: string, status: MemoryStatus) =>
  invoke<void>('update_memory', { id, content, status })
export const deleteMemory = (id: number) => invoke<void>('delete_memory', { id })
export const journal = (limit?: number) => invoke<JournalEntry[]>('journal', { limit })
export const mcpStatus = () => invoke<McpStatus>('mcp_status')

/** Human label and the argument worth showing, per tool. MCP tools are `server__tool`. */
const TOOL_LABELS: Record<string, [string, string]> = {
  read_file: ['Read', 'path'],
  list_files: ['Listed', 'path'],
  create_note: ['Saved note', 'title'],
  search_notes: ['Searched notes', 'query'],
  web_fetch: ['Fetched', 'url'],
  web_search: ['Searched web', 'query'],
  remember: ['Suggested memory', 'fact'],
}

export function describeCall(call: ToolCall): { label: string; subject: string } {
  let args: Record<string, unknown> = {}
  try {
    args = JSON.parse(call.function.arguments || '{}')
  } catch {
    /* malformed arguments: show the label alone */
  }
  const known = TOOL_LABELS[call.function.name]
  if (known) {
    const value = args[known[1]]
    return { label: known[0], subject: typeof value === 'string' ? value : '' }
  }
  const [server, tool] = call.function.name.split('__')
  return tool ? { label: tool.replaceAll('_', ' '), subject: `${server} MCP` } : { label: call.function.name, subject: '' }
}
