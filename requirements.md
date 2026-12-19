# Interview Assist

**Product requirements · Draft · 19 December 2026**

Interview Assist is a small, translucent desktop panel for live interviews. While another person is speaking, the user clicks **Listen** or double-presses a global shortcut. The panel shows the question as it is transcribed, then streams a response from the user's agent. The user can type a follow-up without repeating the context or leaving the call.

**First release.** Deliver the complete question-to-answer flow in one always-on-top window. Use **Rust**, **GPUI** for the interface and **Rig (rig.rs)** to connect to the user's existing agent. Screen-share exclusion is deferred. Assume the panel may be visible in a screen share or recording.

**Proposed first test environment.** macOS on Apple silicon, using a live call and headphones. Windows is a portability consideration. The app operates independently of the meeting platform.

## Product map

| Moment | What the user does | What the panel does |
| --- | --- | --- |
| Set up once | Enter the agent and speech settings. Record a shortcut. | Test each connection separately and show which audio output is active. |
| Start session | Choose **Start session** and position the panel. | Start with empty context. Show **Ready** and a local audio level, or **Text only** if audio is unavailable. |
| Ask by audio | Click **Listen** or double-press the chosen key combination. | Show **Listening** and live text. Send one question when speech ends, or immediately on **Send now**. |
| Ask by text | Type and press **Enter**. | Skip transcription and use the same agent, prompt and conversation. |
| Read | Stay in the meeting app. | Show **Waiting for agent**, then render text as it arrives. Keep the latest answer visible. |
| Continue | Ask again, by either route. | Preserve the session and reuse completed turns. Each new audio question needs a trigger. |
| Reset | Choose **New session**. | Cancel pending work, clear context and buffered audio, and open an empty session with settings intact. |

**Example.** A caller asks how a queue handles duplicate deliveries. The user triggers Listen as the question begins and reads the answer as it streams. Typing “What if the worker crashes after the database write?” builds on that exchange. After New session, the next request contains no queue discussion.

## 1. The floating panel

Start with one borderless panel, approximately **360 × 240 logical pixels**, collapsible to a single control strip. Dimensions and timings below are proposed defaults to validate.

| Area | Always available | During a turn |
| --- | --- | --- |
| Header | Drag handle, session state, collapse, settings, session menu | Show local buffering, active transmission or paused audio in words and icons. |
| Body | Latest answer, scroll back to earlier turns | Show a compact live transcript above the answer. Replace provisional words in place. |
| Footer | Listen, compact text field, Send | Listen becomes **Send now**. Offer **Cancel** during capture and **Stop** during generation. |

- Keep the panel above ordinary apps without stealing keyboard focus when triggered globally or when text arrives. Focus the composer only on explicit interaction. **Shift+Enter** adds a line break.
- Drag anywhere via the header, resize from an edge, adjust background opacity and font size. Keep text opaque. Restore position and size on launch, clamped to a connected display.
- Wrap long answers, scroll within the panel and preserve manual scroll position. Offer **Jump to latest** when the user scrolls up. Never grow the window to fit a response.
- Keep the audio state visible when collapsed. Collapse preserves current activity. **Pause audio** cancels any unsent audio question, releases the input and clears buffered sound. Typed chat and responses already streaming stay active.

[GPUI window options][gpui-options] and [transparent backgrounds][gpui-alpha] cover much of the presentation. Its documented [floating window behavior][gpui-kind] concerns the parent window. Validate cross-app pinning, full-screen spaces, text input and focus separately. A [global shortcut][hotkey] must work while another app owns focus.

## 2. One trigger, one question

1. **Ready.** At session start, request system-audio access and default to the computer's playback output. Keep the last **one second** in an overwriting memory buffer to recover the start of a word. Make this lead-in adjustable down to zero. No audio leaves the device while ready. This mode cannot recover an entire question asked before the trigger.
2. **Trigger.** Recognize two distinct presses of the configured combination within **400 ms**, with release between presses. Ignore key repeat and single presses. Reject conflicts when saving and retain the last working shortcut. A click and the shortcut invoke the same action.
3. **Listening.** Send the lead-in once, then stream new audio in order. Buffer briefly while connecting. Show provisional words immediately. Never submit provisional text to the agent. A second trigger while listening means **Send now**.
4. **Finish.** Auto-submit the first complete, nonempty utterance. Send now ends capture early and waits for the final transcript. If manual and automatic completion race, submit once. Stop transmitting after the turn. Cancel discards the pending turn.
5. **Recover.** If speech does not start within **8 seconds**, return to Ready without contacting the agent. At **90 seconds** of capture, stop and offer the transcript for review. If finalization fails, preserve available text as an editable draft and require explicit Send.

**Audio scope.** Never open the microphone, capture screen images or change meeting playback. System output may include notifications, other tabs or several speakers. Label it **System audio**. Let the user select another output when the meeting uses a headset. On route loss or permission revocation, stop sending, show the affected source and keep typing available. Never switch silently to a broader source.

**Proposed speech service.** Start with [Deepgram Flux][flux] for automatic turn detection and [manual completion][flux-manual]. Use one final turn event for submission. Speculative requests could call the user's tools twice. Benchmark the first and last words, pauses inside technical questions and the [manual finish behavior][flux-last-word] before settling on defaults. Keep the speech provider replaceable.

**Platform candidates.** Evaluate [Core Audio taps][apple-audio] on macOS and [WASAPI loopback][windows-audio] on Windows. App-specific audio is a later refinement where supported. A browser process can contain audio from multiple tabs.

## 3. Agent, streaming and session boundaries

Use **Rig (rig.rs)** as the Rust client for the user's OpenAI-compatible agent. The desktop product owns interaction, transcription, request context and response display. The user supplies the agent, tool definitions, tool execution and orchestration.

- Target [streaming Chat Completions][chat-api] explicitly through [Rig's OpenAI provider][rig-openai]. Preserve the configured base path, including any version or gateway prefix. Append the chat route once. Base URL, model ID and key must be sufficient for a compatible endpoint.
- Send the configured system prompt, prior completed exchanges in order and the new question once. Treat typed and transcribed questions as user messages. Keep prompts, tool arguments and internal events out of the answer.
- Render [streamed text][rig-stream] on arrival. Keep **Waiting for agent** visible through remote tool work. If the endpoint asks the desktop to execute a tool, report an incompatible endpoint. Never execute it locally or silently render an empty answer.
- Allow one active turn. While an answer streams, keep the composer editable and disable Listen and Send until completion or Stop. Mark interrupted answers **Incomplete** and exclude them from [future context][rig-memory]. Offer manual retry and warn that an earlier remote action may already have run.
- Keep conversation history in memory for the active session. On context overflow, preserve the visible history and offer to retry with recent complete turns or start fresh. Never silently switch providers or discard context.
- **New session** invalidates all prior turn identifiers before clearing the panel, drafts, history and audio. Ignore late transcription and response events. **End session** and quit release audio and clear local session data. Remote cancellation and deletion depend on the endpoint. A stateful backend must provide a way to isolate new sessions.

## 4. Settings and data

| Group | User controls |
| --- | --- |
| Agent | Base URL, model ID, API key, editable system prompt, **Test connection** using a synthetic prompt and a streaming check |
| Speech | Speech key, supported model and language, output source, local level test, connection test with sample audio, lead-in duration, pause or resume audio |
| Shortcuts | Record and test the Listen combination and adjust the double-press interval |
| Appearance | Background opacity, font size, reset position and size |

Save preferences in the app across launches. No environment variables or config-file editing required. Apply prompt changes to the next turn. When changing the agent destination or credentials, offer to start a fresh session before applying the change. Never forward the prior conversation to the new destination.

Store keys separately in [macOS Keychain][keychain] or [Windows Credential Manager][credman]. Mask saved keys and allow replacement or deletion. Use encrypted network connections for remote services. Keep raw audio, credentials and conversation contents out of logs and local files. Explain which service receives audio and which receives text before the first transmission. Provider retention is separate from local storage.

## 5. Release checks

| Check | Pass condition |
| --- | --- |
| First use | Configure and test the agent entirely through Settings. A typed request works with no speech key and with audio permission denied. |
| Shortcut | From another app, one press or holding the keys does nothing. A valid double-press starts exactly one capture. Remapping disables the old shortcut. |
| Focus and layout | Trigger from a meeting or editor, type with an input method, switch displays and unplug one. No unexpected focus changes, clipped controls or unreachable panel. |
| Audio | Test speakers, wired and Bluetooth headsets, a non-default meeting device, silence, permission denial and device loss. No microphone use, idle audio uploads or unintended fallback. |
| Turn correctness | Replay a short question, a multi-clause question with pauses and an utterance ending as Send now is pressed. Each question produces one complete agent request. Silence and cancellation before submission produce none. |
| Continuity | Verify audio → typed follow-up → audio. Reset during transcription and during streaming. No previous content or late events appear in the fresh session. |
| Recovery | Simulate invalid credentials, rate limits, an unreachable agent and a broken stream. Show the failing service, preserve recoverable text and offer an explicit retry. No automatic duplicate agent calls. |

**Proposed latency targets, unmeasured.** On a named reference device, network and endpoint, measure at least 100 turns and report median and 95th percentile. Separate cold starts, warm requests and tool-using turns. Track [transcription delay and end-of-turn delay][latency] independently.

| Measure | Target at the 95th percentile |
| --- | ---: |
| Recognized trigger to visible Listening state | 100 ms |
| First speech after trigger to first provisional words | 1 s |
| Final spoken word to first visible answer text, warm agent without tools | 2.5 s |
| Typed Send to first visible answer text, warm agent without tools | 1.5 s |
| First received text fragment to visible text, including typed turns | 100 ms |

## 6. Delivery order and precedents

1. **Build the panel.** Validate cross-app pinning, drag, resize, opacity, keyboard focus and the compact layout.
2. **Complete the typed path.** Verify settings, streamed answers, cancellation, history and session reset against the user's endpoint.
3. **Add audio.** Validate the global shortcut, local buffer, automatic and manual finish. Measure latency and check recovery during a live call.

The first release excludes a meeting bot, screen analysis, continuous cloud transcription, local tool execution, an agent builder and a persistent interview archive.

| Documented precedent | Decision it informs |
| --- | --- |
| [Onscreenly](https://github.com/paypilotlabs/onscreenly) describes a compact toolbar and answer panel. [Pluely](https://docs.pluely.com/docs/settings/listen-controls) separates pause from ending a session. | Keep controls small and preserve conversation context when audio pauses. |
| [AudioCap](https://github.com/insidegui/AudioCap) demonstrates per-process Mac audio. [Nota](https://github.com/kwp-lab/nota) documents Windows device and process capture, including browser limitations. | Distinguish system output from isolated meeting audio. |

These are published examples. No third-party product was independently tested for this document.

### Deferred research · screen sharing

The eventual goal is a panel the user can read while viewers see unobstructed shared content. [Apple's legacy window setting][apple-window] cannot guarantee this, and [ScreenCaptureKit filters][apple-filter] are controlled by the capturing app. Windows offers [exclusion on supported capture paths][windows-share]. When revisiting this feature, test window, tab and full-display sharing separately from a remote participant's view in [Teams][teams], [Zoom][zoom] and [Meet][meet]. This work is outside first-release acceptance.

[windows-share]: https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity
[apple-window]: https://developer.apple.com/documentation/appkit/nswindow/sharingtype-swift.enum/none
[apple-filter]: https://developer.apple.com/documentation/screencapturekit/sccontentfilter
[gpui-options]: https://docs.rs/gpui/latest/gpui/struct.WindowOptions.html
[gpui-alpha]: https://docs.rs/gpui/latest/gpui/enum.WindowBackgroundAppearance.html
[gpui-kind]: https://docs.rs/gpui/0.2.2/gpui/enum.WindowKind.html
[hotkey]: https://docs.rs/global-hotkey/latest/global_hotkey/
[flux]: https://developers.deepgram.com/docs/flux/quickstart
[flux-manual]: https://developers.deepgram.com/reference/speech-to-text/listen-flux
[flux-last-word]: https://developers.deepgram.com/changelog/2026/12/16
[apple-audio]: https://developer.apple.com/documentation/CoreAudio/capturing-system-audio-with-core-audio-taps
[windows-audio]: https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording
[chat-api]: https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create
[rig-openai]: https://rig.rs/docs/integrations/model_providers/openai/
[rig-stream]: https://rig.rs/docs/concepts/streaming/
[rig-memory]: https://rig.rs/docs/concepts/memory/
[keychain]: https://developer.apple.com/documentation/security/adding-a-password-to-the-keychain
[credman]: https://learn.microsoft.com/en-us/windows/win32/secbp/handling-passwords
[teams]: https://support.microsoft.com/en-us/teams/meetings/present-content-in-microsoft-teams-meetings
[zoom]: https://support.zoom.com/hc/en/article?id=zm_kb&sysparm_article=KB0063824
[meet]: https://support.google.com/meet/answer/9308856?co=GENIE.Platform%3DDesktop&hl=en
[latency]: https://developers.deepgram.com/docs/measuring-streaming-latency
