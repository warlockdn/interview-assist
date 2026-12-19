# Interview Assist · Typed chat and sessions

**Plan 2 of 3 · Rust, GPUI and Rig (rig.rs) · macOS on Apple silicon**

An interviewer types a question in a floating panel, reads the response as it arrives and asks a follow-up without repeating the conversation. Starting a new interview must leave no trace of the previous exchange in the next request.

## What to deliver

A working text-only assistant that connects to a user-supplied OpenAI-compatible agent. Setup, connection testing and conversation controls live inside the app. No speech key, device permissions, environment variables or manual configuration files are required.

**Starting point.** Reuse the compact GPUI panel if available. For an independent build, provide a movable, resizable, always-on-top window around 360 × 240 logical pixels. Include a status and session header, scrollable conversation, settings and an editable footer with Send. Keep Listen disabled. A later audio feature will submit a finalized question through the same path as typed text.

The remote agent owns its tools and orchestration. The desktop client manages requests, visible responses and session context. Screen-share exclusion remains deferred.

## First-use walkthrough

1. Open **Settings → Agent**, configure the endpoint, model, key and system prompt. Run **Test connection** and save.
2. Choose **Start session**. Type “How should a queue consumer handle duplicate deliveries?” and press **Enter**.
3. Read the answer as it streams. While it arrives, type “What if the worker crashes after writing to the database?” Send it after the first answer completes.
4. Start another question, press **Stop** midway and inspect the incomplete response. The next request must omit that interrupted exchange.
5. Choose **New session**. Verify that the panel is empty and the next request contains only the current system prompt and new question.

## Build 1 · Connect the agent

| Setting | Required behavior |
| --- | --- |
| Base URL | Accept an API root with an optional gateway or version prefix. Preserve the prefix, normalize trailing slashes and append the Chat Completions route once. Use HTTPS for remote services. |
| Model ID | Accept the endpoint's exact model name. Reject blank values. Do not require model discovery. |
| API key | Store in macOS Keychain. Mask saved values and support replacement or removal. Never send a stored key to a different destination automatically. |
| System prompt | Provide a multiline editor. Save changes for the next request without altering an answer in progress. |
| Test connection | Identify the text destination before the first transmission. Send a short synthetic question with the proposed settings, verify streamed text and completion, then discard the test exchange. |

Use Rig's explicit **Chat Completions** interface. For example, an API root ending in `/gateway/v1` must produce a request to `/gateway/v1/chat/completions`. Verify compatibility with a real streaming request. A reachable server alone does not establish that the model can stream.

Keep saved settings across launches. Canceling edits keeps the previous configuration. When the endpoint or credentials change during an interview, offer **Apply and start new session** or **Cancel**. Do not send the old conversation to the new destination, including during connection tests.

## Build 2 · Submit and display one turn

A turn consists of one question and its response. Capture the session, question, active settings and completed history at submission. Each request contains the system prompt once, completed user and assistant exchanges in order, then the current question once.

| State | Panel behavior |
| --- | --- |
| No session | Show **Start session** or an actionable setup message. Opening the app never sends a question. |
| Ready | **Enter** or **Send** submits nonblank text. **Shift+Enter** adds a line. Let input methods finish composition without submitting. |
| Waiting for agent | Show the submitted question and **Stop**. Keep the waiting label while the remote agent uses tools. |
| Streaming | Append visible answer fragments to the same response. Keep the next draft editable. Disable submission until the active turn ends. |
| Complete | Commit the question and answer to session context once. Restore Send without overwriting the next draft. |
| Incomplete | Keep any partial answer visible with its status. Exclude the entire interrupted turn from future context. Offer an explicit retry. |

Render only user-facing answer text. Hide protocol events, tool arguments and internal instructions. If the server requests local tool execution, report that the endpoint must handle its own tools.

Never steal focus when fragments arrive. Follow the answer while the reader is at the bottom. If they scroll up, preserve their position and offer **Jump to latest**. Collapsing the panel leaves the response running.

## Build 3 · Isolate sessions and recover from failures

- **Stop** cancels local consumption immediately. Discard later events from that request, even after another question starts. A remote operation might already have run. Explain this before retrying and never automatically replay a question.
- **New session** invalidates pending work, clears the draft, visible exchanges and request history, then starts empty with saved settings. **End session** and quit clear the same data without starting another session.
- **Stateful endpoints** must isolate conversations using their own supported session mechanism. If isolation cannot be established, flag that limitation. Local reset cannot guarantee remote deletion.
- **Connection or model errors** identify the failing service and offer a corrective action. Preserve the failed question separately from any new draft. Handle invalid credentials, unknown models, rate limits, timeouts, empty responses and broken streams.
- **Context overflow** preserves visible history. Offer a retry using recent complete exchanges or a fresh session. Never silently drop context or change models.

Keep interview content in memory only. Exclude keys, prompts, questions and answers from diagnostic logs. Timing and status records should contain no interview text.

## Acceptance checklist

Use a controllable test endpoint to reproduce delays and failures, then verify the configured agent. Inspect outgoing messages using synthetic interview content.

- [x] **Setup.** A first-time user can configure, test and save in the panel. The connection test sends no history and leaves no chat entry. Settings survive relaunch. Interviews do not.
- [x] **Streaming.** Delay the final fragment. Earlier text appears while the request is open. Repeated Enter presses produce one request, and a draft typed while waiting survives completion.
- [x] **Context.** Run the queue example. The second request contains the first completed exchange exactly once. An interrupted exchange is absent from the next request.
- [x] **Isolation.** Reset during waiting and streaming. Release a queued late fragment from the old session and verify no change to the new panel or outgoing history. Repeat after switching endpoints. The desktop test confirmed the old connection had already closed; the session-state test separately verifies rejection of stale turn events.
- [x] **Recovery.** Exercise authentication failure, rate limiting, context overflow, a disconnected stream and an unexpected tool request. Recovery requires no app restart and produces no automatic duplicate calls.

The macOS desktop walkthrough passed 278 scripted checks and inspected 31 synthetic requests across two loopback endpoints. It exercised first-use settings, Keychain persistence and removal, draft preservation, resets and endpoint switching, and explicit recovery. The signed bundle also launched at the 320 × 200 minimum size with no active session. All 16 Rust tests passed in ten consecutive runs.

**Proposed latency targets.** Measure from Send to the first visible answer text and from receipt of the first text fragment to display. Target the 95th percentile at 1.5 seconds for a warm agent without tools and 100 ms for rendering. Record cold starts and tool-using turns separately. A waiting label does not count as answer text.

### Latency verification

Measured on an Apple M1 Mac running macOS 27.0, with the panel expanded and each synthetic question in a fresh session. The first GPUI paint of answer text is the display timestamp. The real model was SmolLM2 135M at temperature 0, served by Ollama 0.30.10 over loopback. The Settings connection test also succeeded against this model.

| Run | Samples | Send → first paint, median / P95 | Fragment → first paint, median / P95 |
| --- | ---: | ---: | ---: |
| Warm model, no tools | 100 | 60 / 68 ms | 10 / 18 ms |
| Cold model reload after Ollama unload | 1 | 593 ms | 3 ms |
| Fixture simulating 300 ms of remote tool work | 5 | 310 / 318 ms | 4 / 12 ms |

[Product requirements](../requirements.md) · [Plan 1 · Floating panel](01-floating-panel.md) · [Plan 3 · Live audio](03-live-audio.md)
