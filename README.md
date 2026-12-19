# Interview Assist

A floating macOS panel for chatting with your OpenAI-compatible interview agent.

## Run on Apple silicon

Install Rust and Xcode or its command-line tools. From the project directory, build and launch with `cargo run --locked`. After the first build, `cargo run --locked --offline` builds without accessing the Cargo registry. Chat still needs a reachable agent.

For a Finder-launchable app, run `sh scripts/bundle.sh` and open `target/Interview Assist.app`.

If the shell selects an SDK newer than its linker, use Xcode’s matching SDK.

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
SDKROOT="$(xcrun --sdk macosx --show-sdk-path)" cargo run --locked --offline
```

## Ask an interview question

1. Open **Settings → Agent**. Enter the API root (for example `https://agent.example/gateway/v1`), exact model ID, API key if required, and system prompt. For HTTP(S) endpoints, the panel adds `/chat/completions` to the root. Plain HTTP is available for loopback endpoints. A blank key field keeps the saved key for the same destination; use **Remove** to clear it.
2. Select **Test connection**, review the destination, and select **Send test**. A successful test means the model returned streamed text and completed. Save your settings.
3. Select **Start session**. Enter submits, and Shift+Enter adds a line. You can type the next question while the answer arrives. Use **Stop** to interrupt the reply locally. **Retry** is explicit because a remote action might already have run.
4. Use the session menu to start fresh or end the interview. For a stateful agent, **Settings → Isolation** accepts a supported `X-…` header such as `X-Session-ID`. The panel generates a fresh ID for every session and connection test; the service must honor the header. Local reset cannot delete server-side data.

Drag the panel by its header, resize from an edge, or collapse it while the answer streams. Scroll up to hold your place and use **Jump to latest** to follow again. **Settings → Appearance** controls backdrop opacity and type size. Use **Command+Q** from the app or **Settings → Appearance → Quit**.

**Hide from capture & Dock** (Settings → Appearance, on by default) asks macOS to exclude the panel from screen capture and removes the Dock icon and Command+Tab entry. Turn it off to bring back the Dock icon and its **Quit** menu. The capturing app decides whether to honor the exclusion. Before relying on it, test the exact sharing mode (window, tab or full screen) from a remote participant's view. Sharing a single window or tab is the dependable way to keep the panel out of view.

Agent and appearance settings persist in Application Support. API keys are stored in macOS Keychain. Drafts and interview exchanges are kept in memory; every launch starts without a session. The app needs no audio key or device permissions.

## Try OpenCode Responses WebSocket

In **Settings → Agent**, paste one of the [OpenCode WebSocket URLs](https://opencode.ai/docs/console/api/responses-websocket):

| Account | Base URL |
| --- | --- |
| OpenCode Models | `wss://opencode.ai/inference/openai/v1/responses` |
| OpenCode Go | `wss://opencode.ai/inference/go/openai/v1/responses` |

Enter an eligible model ID from the matching catalog and an OpenCode personal or service-account API key. Use **Test connection → Send test**, then save. A `wss://` URL selects Rig’s Responses WebSocket; existing `https://` settings still use Chat Completions. The app adds `x-opencode-session` automatically, and a key saved for another destination is never reused for the WebSocket URL.

Follow-ups use the last completed response on the same socket. **Stop**, a session reset, or a connection failure closes that socket. The next explicit send reconnects with just the completed local conversation. The connection test always uses a separate socket and session ID.

Run the local transport and session tests with `cargo test --locked`. See the [typed chat acceptance checklist](requirements/02-typed-chat-and-sessions.md#acceptance-checklist) for verification status.
