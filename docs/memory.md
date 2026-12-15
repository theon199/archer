# Archer Memory

For the local macOS build, run `sh scripts/build-memory-macos.sh` with Rust and pnpm installed. The script verifies pinned BGE assets and builds **Archer.app** in `target/release/bundle/macos`. This build uses the standard Archer profile at `~/Library/Application Support/dev.archer.desktop`. It backs up older databases before upgrading them. The packaged model works offline. Without model resources or on other platforms, keyword and entity search still work.

## Using memory

- **Memory → Library** organizes facts by category and workspace. Add a memory manually, or tell Archer something durable such as “I prefer concise answers.” Open Learning to see the queue or process it immediately. Review, edit, pin, merge or forget individual records in the detail pane.
- **Memory → Learning** can require approval for every suggestion. Import a selected chat to extract candidates for review. This sends eligible owner messages to the configured primary model. Archer does not automatically scan old chats.
- **Needs review** contains uncertain or sensitive suggestions. Keep credentials out of chat. Automatic filtering is heuristic and can miss unusual formats.
- **History** shows superseded records. Explicitly asking about an earlier value makes historical records eligible for retrieval. Edits are visible in the record’s revision history.
- **Dreams** considers up to 60 recent personal facts and past dreams. Suggestions stay separate from recall until confirmed.
- Use the brain switch in a chat to pause long-term memory. This suppresses the profile, memory lookup, learning and chat history tool for that chat. The conversation is still stored locally and earlier turns in the same chat remain visible to the model.
- A short status below the reply shows when priority messages are queued. **Saved to Preferences** (or another category) appears only after a memory is stored, and **Needs review** means the suggestion is waiting for approval. Expand **Memories used** to inspect the records supplied to the model. This indicates what Archer retrieved, not a guarantee the model relied on a particular fact. Forgetting removes records, embeddings and usage links. It does not erase chat transcripts, backups or already generated answers.

## Data and performance

SQLite stores facts, revision chains, evidence links and names with a full-text index. Personal facts are eligible in every workspace. Project facts require an exact approved working folder. The macOS encoder computes normalized 384-component vectors on a blocking worker, with a five-minute idle timeout. Each vector uses 1,536 bytes before database overhead. The application can rebuild these derived vectors from the facts. Editing a record invalidates its vector.

Each turn combines keyword, semantic, project, entity and recency signals. Automatic context includes at most eight complete facts within 1,040 UTF-8 bytes plus framing. The model can request another bounded lookup via `memory_search`. The limit applies to automatic memory context, separate from conversation history, profile and tools. Background learning uses the primary model. Retrieved facts are part of the normal chat prompt and follow the chat's configured fallback routing.

On an existing pre-upgrade profile, the first run creates a private SQLite snapshot alongside the database, then migrates it transactionally. Backups contain private data. For rollback, quit Archer and restore the snapshot to an empty profile using the older app. Never combine a restored database with another database's WAL or SHM files.

## Verification

Run `cargo test --release -p archer-core` and `cd apps/desktop && pnpm build`. After fetching model assets, run `cargo test --release -p archer-core --lib recall:: -- --include-ignored --nocapture` to include real semantic recall and the synthetic 10,000-row benchmark. The opt-in `live_spark_learning` test uses ARCHER_TEST_URL and ARCHER_TEST_MODEL and sends a synthetic preference to that endpoint.

## Hybrid learning

Working memory uses the existing conversation and a pointer to a recent owner message. On short follow-ups such as “How much does it cost?”, that topic helps search the local library. The cue shortens after a day, expires after two days, and resets when changing workspaces or switching memory off. It is never inserted as an approved fact.

The durable queue stores message IDs and scheduling information. It skips greetings, likely credentials, code and attached content. After a successful response, explicit saves, corrections and brief preferences such as “I like owls” get priority. Archer handles these automatically without a skill. Questions like “What do you know about me?” can retrieve approved personal facts even without matching keywords. Other eligible turns are grouped by chat, workspace and model endpoint. Archer schedules a pass after ten meaningful turns, a clear topic switch, or fifteen idle minutes. Requests are bounded to ten messages and automatic batches split at 12,000 bytes. A single background worker processes them while the app is open. It waits for chat generation to finish before starting another request. Failed requests retry with backoff from 30 seconds up to an hour. Queued messages survive restarts and remain tied to the original endpoint. Pausing a chat discards its pending queue.

**Memory → Learning** shows queue status and offers **Consolidate now**. The model supplies candidate facts with source IDs. Archer verifies them against owner-authored text before writing. Episodic entries pair two source excerpts from a session and require review. Semantic entries capture durable facts. Procedural entries represent workflows. Repeated successful practices can become active after evidence from two separate chats in the same scope. No memory authorizes commands. Overnight Dreams still offers broader connections and possible conflicts for review.

The strength meter combines importance (25%), independent evidence (20%), usefulness (20%), confidence (20%) and recency (15%). Unresolved corrections reduce the score. Use **Useful** or **Not useful** in a memory’s details to adjust future ranking. Retrieval by itself never counts as success. The recency component halves after 30 days for episodes, 90 for projects, 180 for workflows and 365 for preferences. Pinned facts and identity entries have no recency penalty. Low scores never automatically delete facts.
