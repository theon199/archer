import { Channel, invoke } from '@tauri-apps/api/core'

export type Role = 'system' | 'user' | 'assistant' | 'tool'
export type ToolCall = { id: string; type: string; function: { name: string; arguments: string } }
export type Conversation = {
  id: number
  title: string
  updated_at: number
  working_folder: string | null
  kind: 'chat' | 'subagent' | 'scheduled'
  parent_id: number | null
  tool_groups: string[] | null
  preapproved: string[]
  /** Null uses the default persona from Settings. */
  persona: string | null
  /** `coding` for the focused coding harness. */
  mode: 'chat' | 'coding'
}
export type StoredMessage = {
  id: number
  role: Role
  content: string
  reasoning: string
  tool_calls: ToolCall[]
  tool_call_id: string | null
  /** Images on a user message, as data: URLs. */
  images: string[]
  created_at: number
}
export type AgentEvent =
  | { type: 'content'; text: string }
  | { type: 'reasoning'; text: string }
  | { type: 'tool_call'; call: ToolCall }
  | { type: 'tool_result'; id: string; output: string; is_error: boolean }
  /** Waits for `respond(id, 'once' | 'always' | 'deny')`. */
  | { type: 'approval'; id: string; request: ApprovalRequest }
  /** Waits for `respond(id, answer)`: a string for single/text, a string array for multi. */
  | { type: 'question'; id: string; question: Question }
  | { type: 'todo'; items: TodoItem[] }
  /** e.g. which fallback endpoint answered. */
  | { type: 'notice'; text: string }

export type ApprovalRequest = {
  kind:
    | 'command' | 'code' | 'write' | 'patch' | 'delete' | 'delete_permanent' | 'move' | 'copy' | 'mkdir'
    | 'skill' | 'schedule' | 'browser' | 'browser_eval' | 'screenshot' | 'computer'
  /** Folder the command runs in, the file's folder, or the page URL for browser actions. */
  folder: string
  /** The command line, or the file path. */
  subject: string
  /** Preview: new file content (head), a before/after of the patch, or the whole script. Empty for commands. */
  detail: string
  /** Commands only: what "Always allow" would allow, e.g. `cargo test`. */
  prefix: string | null
}
export type Question = { question: string; kind: 'single' | 'multi' | 'text'; options: string[] }
export type TodoStatus = 'pending' | 'in_progress' | 'done'
export type TodoItem = { text: string; status: TodoStatus }
export type SearchHit = {
  conversation_id: number
  conversation_title: string
  message_id: number
  /** Matched words are wrapped in [ and ]. */
  snippet: string
  created_at: number
}
export type Decision = {
  conversation_id: number | null
  conversation_title: string | null
  created_at: number
  tool: string
  subject: string
  /** e.g. "approved once", "denied", "always allowed: cargo test", "refused by deny list: rm -rf /" */
  decision: string
}
export type TurnResult = { messages: StoredMessage[]; error: string | null; stopped: boolean }

/** Failed tool results are saved with this prefix (see archer-core agent.rs). */
export const isToolError = (m: StoredMessage) => m.content.startsWith('Error: ')

export const listConversations = () => invoke<Conversation[]>('list_conversations')
export const getMessages = (conversationId: number) => invoke<StoredMessage[]>('get_messages', { conversationId })
export const deleteConversation = (conversationId: number) => invoke<void>('delete_conversation', { conversationId })
/** `@` references in `content` are expanded and attached by the backend; it rejects the send if one can't be read.
 * `workingFolder` is only used when this starts a new conversation. */
export const sendMessage = (conversationId: number | null, content: string, workingFolder: string | null, images: string[] = []) =>
  invoke<{ conversation: Conversation; message: StoredMessage }>('send_message', { conversationId, content, workingFolder, images })
/** Captures the screen, or a window the owner clicks, as a data: URL. */
export const captureScreen = (window: boolean) => invoke<string>('capture_screen', { window })
export const setWorkingFolder = (conversationId: number, folder: string | null) =>
  invoke<Conversation>('set_working_folder', { conversationId, folder })
/** Paths of the project context files (ARCHER.md, AGENTS.md, ...) that would be loaded for this folder. */
export const contextFiles = (folder: string) => invoke<string[]>('context_files', { folder })
export const getTodos = (conversationId: number) => invoke<TodoItem[]>('get_todos', { conversationId })
/** Answers an `approval` or `question` event. */
export const respond = (id: string, value: unknown) => invoke<void>('respond', { id, value })
/** Up to 20 completions for an `@` path (without the `@`). Folders end with `/`. */
export const completePath = (workingFolder: string | null, prefix: string) =>
  invoke<string[]>('complete_path', { workingFolder, prefix })
export const searchMessages = (query: string) => invoke<SearchHit[]>('search_messages', { query })
export const decisions = (limit?: number) => invoke<Decision[]>('decisions', { limit })
export type FileChange = { path: string; status: 'created' | 'modified' | 'deleted' | 'unchanged'; diff: string }
/** Files one agent turn changed, keyed to the user message it answered. */
export type TurnSummary = { id: string; user_message_id: number; created_at: number; rolled_back: boolean; files: FileChange[] }
export type GitSummary = { branch: string | null; dirty: number; ahead: number; behind: number }
export const listCheckpoints = (conversationId: number) => invoke<TurnSummary[]>('list_checkpoints', { conversationId })
/** Without `turnId`, rolls back the latest turn that changed files. Returns the restored paths. */
export const rollbackTurn = (conversationId: number, turnId?: string) =>
  invoke<string[]>('rollback_turn', { conversationId, turnId: turnId ?? null })
/** Null when the folder is not inside a git repo. */
export const gitSummary = (folder: string) => invoke<GitSummary | null>('git_summary', { folder })
export const gitDiff = (folder: string) => invoke<string>('git_diff', { folder })
export const listModels = () => invoke<string[]>('list_models')
export const setModel = (model: string) => invoke<void>('set_model', { model })

export type PaneInfo = { id: string; kind: 'shell' | 'process'; title: string; running: boolean }
export const paneList = () => invoke<PaneInfo[]>('pane_list')
export const shellOpen = (cwd: string | null, rows: number, cols: number) => invoke<string>('shell_open', { cwd, rows, cols })
export const shellWrite = (id: number, data: string) => invoke<void>('shell_write', { id, data })
export const shellResize = (id: number, rows: number, cols: number) => invoke<void>('shell_resize', { id, rows, cols })
export const shellSnapshot = (id: number) => invoke<string>('shell_snapshot', { id })
export const shellKill = (id: number) => invoke<void>('shell_kill', { id })
export const processOutput = (id: number, from: number) =>
  invoke<{ data: string; next: number; running: boolean }>('process_output', { id, from })
export const processKill = (id: number) => invoke<void>('process_kill', { id })

/** A localhost URL, a file:// URL or an absolute HTML path. Resolves to the URL shown. */
export const previewOpen = (target: string) => invoke<string>('preview_open', { target })
export const previewClose = () => invoke<void>('preview_close')
export const previewCurrent = () => invoke<string | null>('preview_current')
export const previewReload = () => invoke<void>('preview_reload')
export const previewBounds = (x: number, y: number, width: number, height: number) =>
  invoke<void>('preview_bounds', { x, y, width, height })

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

export type DreamKind = 'idea' | 'interest' | 'guess'
export type DreamStatus = 'new' | 'kept' | 'dismissed' | 'confirmed' | 'rejected'
export type Dream = { id: number; kind: DreamKind; content: string; status: DreamStatus; created_at: number }
export const listDreams = () => invoke<{ dreams: Dream[]; last_dream: number; min_memories: number }>('list_dreams')
export const dreamNow = () => invoke<number>('dream_now')
export const answerDream = (id: number, status: DreamStatus) => invoke<void>('answer_dream', { id, status })
export const journal = (limit?: number) => invoke<JournalEntry[]>('journal', { limit })
export const mcpStatus = () => invoke<McpStatus>('mcp_status')

export const setPersona = (conversationId: number, persona: string | null) =>
  invoke<Conversation>('set_persona', { conversationId, persona })
/** Coding chats get files and terminal plus `extraGroups`. */
export const setMode = (conversationId: number, mode: 'chat' | 'coding', extraGroups: string[] = []) =>
  invoke<Conversation>('set_mode', { conversationId, mode, extraGroups })
/** How much file changes, commands and scripts ask first (Settings > Permissions). */
export type PermissionMode = 'ask' | 'auto_edits' | 'full'
export type CodingStatus = { sandboxed: boolean; image: string; docker_note: string | null; writable: boolean }
export const codingStatus = (folder: string | null) => invoke<CodingStatus>('coding_status', { folder })
/** Null fields mean the OS has no such permission (not macOS). */
export type Permissions = { accessibility: boolean | null; screen_recording: boolean | null }
export const computerPermissions = () => invoke<Permissions>('computer_permissions')
export const openPrivacyPane = (pane: 'accessibility' | 'screen' | 'microphone' | 'files') => invoke<void>('open_privacy_pane', { pane })

/** An approval or question from a background turn, answered with `respond(id, ...)`. */
export type BackgroundPrompt = { id: string; event: AgentEvent }
export type Subagent = {
  id: number
  title: string
  status: 'running' | 'done' | 'failed' | 'stopped' | 'idle'
  error: string | null
  answer: string | null
  /** What it is doing right now, while running. */
  activity: string | null
  prompts: BackgroundPrompt[]
}
export const subagentList = (parentId: number) => invoke<Subagent[]>('subagent_list', { parentId })
export const subagentStatus = (id: number) => invoke<Subagent>('subagent_status', { id })
export const subagentStop = (id: number) => invoke<void>('subagent_stop', { id })
export const subagentMessage = (id: number, text: string) => invoke<string>('subagent_message', { id, text })
export const backgroundPrompts = (conversationId: number) => invoke<BackgroundPrompt[]>('background_prompts', { conversationId })

export type Schedule = {
  /** 0 for a new task. */
  id: number
  name: string
  prompt: string
  skill: string | null
  /** Cron expression or a phrase such as "every weekday at 8am". */
  spec: string
  enabled: boolean
  /** Approval kinds that run without asking: see PREAPPROVABLE. */
  preapproved: string[]
  notify: boolean
  working_folder: string | null
  next_run: number | null
  last_run: number | null
  last_status: string | null
  last_conversation_id: number | null
  created_at: number
}
/** Must match `schedule::PREAPPROVABLE` in archer-core. */
export const PREAPPROVABLE: [string, string][] = [
  ['command', 'Run commands'],
  ['code', 'Run scripts'],
  ['write', 'Write files'],
  ['patch', 'Edit files'],
]
export const listSchedules = () => invoke<Schedule[]>('list_schedules')
export const saveSchedule = (task: Schedule) => invoke<Schedule>('save_schedule', { task })
export const deleteSchedule = (id: number) => invoke<void>('delete_schedule', { id })
export const runScheduleNow = (id: number) => invoke<void>('run_schedule_now', { id })
/** Next three run times (epoch ms), or rejects with why the schedule is not valid. */
export const previewSchedule = (spec: string) => invoke<number[]>('preview_schedule', { spec })

export type Skill = { name: string; description: string; body: string; enabled: boolean; files: string[]; text: string }
export const listSkills = () => invoke<Skill[]>('list_skills')
/** Saves a whole SKILL.md; `previous` renames the folder when the name changed. Resolves to the name. */
export const saveSkill = (text: string, previous: string | null) => invoke<string>('save_skill', { text, previous })
export const deleteSkill = (name: string) => invoke<void>('delete_skill', { name })
export const setSkillEnabled = (name: string, enabled: boolean) => invoke<void>('set_skill_enabled', { name, enabled })

/** Writes one chat, or all when `conversationId` is null. Resolves to the number of chats written. */
export const exportChats = (conversationId: number | null, format: 'markdown' | 'jsonl', path: string) =>
  invoke<number>('export_chats', { conversationId, format, path })

/** Human label and the argument worth showing, per tool. MCP tools are `server__tool`. */
const TOOL_LABELS: Record<string, [string, string]> = {
  read_file: ['Read', 'path'],
  list_files: ['Listed', 'path'],
  create_note: ['Saved note', 'title'],
  search_notes: ['Searched notes', 'query'],
  web_fetch: ['Fetched', 'url'],
  web_search: ['Searched web', 'query'],
  remember: ['Suggested memory', 'fact'],
  write_file: ['Wrote', 'path'],
  patch: ['Edited', 'path'],
  delete_path: ['Deleted', 'path'],
  move_path: ['Moved', 'from'],
  copy_path: ['Copied', 'from'],
  make_folder: ['Created folder', 'path'],
  search_files: ['Searched files', 'query'],
  terminal: ['Ran', 'command'],
  process: ['Process', 'action'],
  todo: ['Updated todos', 'action'],
  clarify: ['Asked', 'question'],
  session_search: ['Searched past chats', 'query'],
  git_status: ['Git status', 'cwd'],
  git_diff: ['Git diff', 'path'],
  git_log: ['Git log', 'cwd'],
  execute_code: ['Ran script', ''],
  read_terminal: ['Read terminal', 'pane'],
  preview_open: ['Opened preview', 'target'],
  preview_close: ['Closed preview', ''],
  preview_read: ['Read preview', ''],
  delegate_task: ['Subagent', 'action'],
  schedule: ['Schedule', 'action'],
  skill_view: ['Loaded skill', 'name'],
  skill_manage: ['Saved skill', 'name'],
  browser_open: ['Opened tab', 'url'],
  browser_navigate: ['Browsed to', 'url'],
  browser_read: ['Read page', ''],
  browser_click: ['Clicked', ''],
  browser_type: ['Typed', 'text'],
  browser_scroll: ['Scrolled', 'direction'],
  browser_screenshot: ['Page screenshot', ''],
  browser_eval: ['Ran page script', ''],
  browser_dialog: ['Answered dialog', ''],
  vision_analyze: ['Looked at image', 'question'],
  screenshot: ['Captured screen', 'target'],
  text_to_speech: ['Saved speech', 'filename'],
  x_search: ['Searched X', 'query'],
  computer_screenshot: ['Captured screen', ''],
  computer_click: ['Clicked', ''],
  computer_drag: ['Dragged', ''],
  computer_scroll: ['Scrolled', 'direction'],
  computer_type: ['Typed', 'text'],
  computer_key: ['Pressed', 'keys'],
  computer_list_apps: ['Listed apps', ''],
  computer_focus_app: ['Focused app', 'name'],
}

/** Must match `parse_refs` in archer-core context.rs: whitespace-separated tokens starting with `@`, trailing
 * punctuation trimmed, that are `diff`, an http(s) URL, or contain `/` or `.`. */
export function parseRefs(text: string): string[] {
  const out: string[] = []
  for (const token of text.split(/\s+/)) {
    if (!token.startsWith('@')) continue
    const ref = token.slice(1).replace(/[.,;:!?)]+$/, '')
    const ok = ref === 'diff' || /^https?:\/\//.test(ref) || /[/.]/.test(ref)
    if (ok && !out.includes(ref)) out.push(ref)
  }
  return out
}

/** Saved user messages carry attachments after the text as `<attachment ref="...">` blocks. */
export function splitAttachments(content: string): { text: string; refs: string[] } {
  const at = content.indexOf('\n\n<attachment ref="')
  if (at < 0) return { text: content, refs: [] }
  const refs = [...content.slice(at).matchAll(/^<attachment ref="([^"]*)">$/gm)].map((m) => m[1])
  return { text: content.slice(0, at), refs }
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

export type MemoryUse = { message_id: number; memory_id: number; content: string; reason: string }
export const temporaryMemory = (conversationId: number) => invoke<boolean>('temporary_memory', { conversationId })
export const setTemporaryMemory = (conversationId: number, temporary: boolean) =>
  invoke<void>('set_temporary_memory', { conversationId, temporary })
export const learningReceipts = (conversationId: number) => invoke<Record<number, string>>('learning_receipts', { conversationId })
export const memoriesUsed = (conversationId: number) => invoke<MemoryUse[]>('memories_used', { conversationId })
