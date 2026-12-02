# DESIGN.md: Desktop AI Harness UI Specification

## 1. Visual North Star
- **Core Aesthetic:** Obsidian & Hairline Glass (inspired by **Resend** & **Railway**).
- **Functional Influences:**
  - **Chat & Reading:** **Claude** (typography & reading comfort) + **LobeChat** (refined bubble polish & sidebar).
  - **Menus & Speed:** **Raycast** + **Superhuman** (`Cmd+K` command palette, clean tabbed settings, zero visual clutter).
  - **Agent & Workspace:** **Obsidian** (collapsible workspace panes) + **Cursor** (compact, collapsible tool-call pills for future agent tools).
- **Daily-Driver Rule:** Avoid harsh pure `#000000` behind long-form text. Use layered ink-dark surfaces, ultra-thin `1px` light-catching borders, and strict monochrome restraint. Save color strictly for semantic status (e.g., DGX connected, errors, code syntax) and subtle focus rings.

---

## 2. Tech Stack
- **Shell & Backend:** Tauri v2 (Rust)
- **Frontend:** React + TypeScript + Vite
- **Styling:** Tailwind CSS v4 (`@tailwindcss/vite`, CSS-first `@theme` tokens) + `shadcn/ui` primitives
- **Command Palette:** `cmdk` (`Cmd+K` / `Ctrl+K`)
- **Animations:** `motion` (`import { motion, AnimatePresence } from "motion/react"`)
- **Icons:** `lucide-react` (thin `1.5px` stroke weight)

---

## 3. Color Palette & Surface Layers (CSS Tokens)
Use three distinct dark elevation layers separated by `1px` hairline borders rather than heavy drop shadows:

- `--bg-base`: `#0A0B0F` (Sidebar, window chrome, deepest layer)
- `--bg-canvas`: `#101218` (Main chat canvas)
- `--bg-surface`: `#161922` (AI chat bubbles, floating composer, settings cards)
- `--bg-surface-hover`: `#1D212D` (Hover states, user chat bubble fill)
- `--border-hairline`: `rgba(255, 255, 255, 0.08)` (Default `1px` structural borders)
- `--border-bright`: `rgba(255, 255, 255, 0.15)` (Focused inputs, active cards, specular top-edge highlights)
- `--text-primary`: `#F3F4F6` (High-legibility off-white body text)
- `--text-secondary`: `#9CA3AF` (Timestamps, metadata, inactive sidebar items)
- `--text-muted`: `#6B7280` (Placeholders, keyboard shortcut hints)
- `--accent`: `#8B5CF6` (Subtle Railway-style violet focus ring & primary actions; use sparingly)
- `--status-online`: `#22C55E` (Mint dot for connected DGX endpoint)
- `--status-error`: `#EF4444` (Disconnected / API error indicator)

*Empty-State Detail:* Apply a very faint radial dot-grid pattern (`rgba(255, 255, 255, 0.04)`, `24px` spacing) **only** on the empty "New Chat" canvas, and fade it out once messages appear so reading stays effortless.

---

## 4. Typography
- **UI & Chat Body:** `Inter` or system sans (`-apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif`)
  - Chat body: `14.5px`, line-height `1.65`, letter-spacing `-0.005em`.
- **Code & Technical Metadata (URLs, Model IDs, Shortcuts):** `JetBrains Mono` or `Geist Mono` (`13px`, line-height `1.55`).
- **Markdown Rendering:** Generous paragraph spacing, crisp `1px`-bordered code blocks with language badge + one-click Copy button, and clean subtle horizontal rules.

---

## 5. Layout & Core Components

### A. Left Sidebar (Always Visible, Collapsible)
- Fixed default width `260px` on `--bg-base` with a `1px` right hairline border (`--border-hairline`).
- Smoothly collapses to `0px` via a top-left toggle button or `Cmd+B` / `Ctrl+B`.
- Top: **New Chat** button + compact search trigger.
- Middle: Scrollable conversation history grouped by recency (*Today*, *Yesterday*, *Previous 7 Days*).
- Bottom: **DGX Connection Pill** (green/red status dot + active model name) + **Settings** gear button (`Cmd+,`).

### B. Chat Area (Refined Bubbles)
- Centered reading column (`max-width: 780px`) with generous padding so long responses breathe.
- **User Bubble:** Right-aligned, `max-width: 75%`, background `--bg-surface-hover`, `1px solid var(--border-bright)`, `rounded-2xl rounded-br-sm`, compact padding (`10px 14px`).
- **AI Bubble:** Left-aligned, `max-width: 92%` (wide enough that code blocks and tables never feel cramped), background `--bg-surface`, `1px solid var(--border-hairline)`, `rounded-2xl rounded-bl-sm`, padding (`14px 18px`), subtle copy/regenerate actions revealed on hover.
- **Future-Ready Tool Slot:** Design AI message containers to optionally render compact, Cursor-style collapsible tool pills above/between text blocks (e.g., `[✓ Searched web · 1.2s]`) for upcoming agent features.

### C. Floating Pill Composer (Input Box)
- Floats `16px–20px` above the bottom edge of the chat canvas (`max-width: 760px`, centered).
- Background `rgba(22, 25, 34, 0.85)` with `backdrop-filter: blur(12px)`, `rounded-3xl`, `1px solid var(--border-bright)`, and a soft dark elevation shadow (`0 12px 32px rgba(0, 0, 0, 0.45)`).
- Subtle `--accent` glow on the `1px` border when focused.
- Auto-expanding textarea (`Enter` to send, `Shift+Enter` for newline), inline model badge on the bottom-left, and a crisp send/stop circular button on the bottom-right.

### D. Menus: Settings Modal & `Cmd+K` Command Palette
- **Settings (`Cmd+,`):** Centered frosted modal (`max-width: 680px`) with a clean left-rail navigation (Raycast/Linear style).
  - **Phase 1 Tabs:** *Connection* (Base URL, Optional API Key, Model ID, "Test Connection" button with live latency/status feedback) and *Appearance* (Sidebar default, font size).
- **Command Palette (`Cmd+K`):** Instant centered overlay for *New Chat*, *Open Settings*, *Toggle Sidebar*, and *Switch Model*.

---

## 6. Motion & Animation Rules ("Restrained Spring")
Animations should feel silky and physical, never floaty, bouncy, or slow:
- **Standard Spring Preset:** `{ type: "spring", stiffness: 420, damping: 32, mass: 0.8 }` (used for sidebar collapse, modal open/close, and future tool-pill expansions).
- **Micro-Interactions:** `120ms–160ms` CSS ease-out transitions for hovers, border highlights, and button presses (`active:scale-[0.98]`).
- **Message Entrance:** Subtle `6px` upward fade-in (`180ms`); never bounce individual chat bubbles or animate streaming tokens per character.
- **Accessibility:** Respect `prefers-reduced-motion` via `<MotionConfig reducedMotion="user">`.

---

## 7. Phase 1 Scope Guardrail
Build **only** the foundation cleanly so we can iterate:
1. App shell (collapsible sidebar + main chat canvas + floating pill composer).
2. Streaming OpenAI-compatible chat client in Rust connected to the UI via Tauri events.
3. Settings modal (persisted locally) with Base URL, API Key, Model ID, and **Test Connection**.
4. `Cmd+K` command palette.
