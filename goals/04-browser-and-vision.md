# Goal 4: Local browser automation and vision

Let Archer drive a browser on the owner's machine and understand images, using only local software. Goals 1 to 3 must already be in place. Read README.md, AGENTS.md and docs/v1-todo.md, then extend the existing tool-group pattern.

## Build

1. **Local browser over CDP**: a new `browser` tool group that finds an installed Chromium-family browser (Chrome, Chromium, Brave or Edge) on macOS, Windows or Linux and launches it with a dedicated Archer profile folder and a remote debugging port, or attaches to a CDP URL set in Settings. Tools: `browser_open` (new tab with URL), `browser_navigate`, `browser_read` (page text and a compact list of interactive elements with ids), `browser_click` (by element id or x,y), `browser_type`, `browser_scroll`, `browser_screenshot`, `browser_eval` (JavaScript, behind an approval card), and `browser_dialog` (accept or dismiss alerts, confirms and prompts). Use a small CDP client crate or a minimal WebSocket client; do not bundle a browser.
2. **Safety for the browser**: navigation to non-http(s) schemes is refused, typing into password fields is refused, and any click on a submit or purchase-looking button asks for approval first. Every browser action lands in the action journal with the URL.
3. **Image input**: paste or drag images into the composer (clipboard paste included), show thumbnails, and send them as OpenAI-compatible image content parts. A Settings toggle marks the current model as vision-capable; if it is not, tell the owner instead of sending images.
4. **Vision tool**: `vision_analyze` takes an image path, a browser screenshot or a pasted image plus a question, and sends it to the vision-capable model (the main model, or a separate vision endpoint set in Settings). Browser screenshots can be passed straight to it.
5. **Screen capture**: a composer button and a `screenshot` tool (behind an approval card) that captures the screen or a window and attaches it as an image.

## Rules

- Keep `cargo test --workspace` and `pnpm build` passing. Add focused tests for browser executable discovery, scheme and password-field refusals, and building image content parts. CDP behavior can be tested against a fake WebSocket server; mark real-browser checks as manual.
- Never claim a mocked browser or model as a verified real integration.
- Never use em dashes in code comments, docs or UI copy.
- Update README.md and docs/v1-todo.md, including which checks still need a real vision model. Commit on `main` when done.
