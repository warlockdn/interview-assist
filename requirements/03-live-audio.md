# Interview Assist · Live audio

**Plan 3 of 3 · Rust, GPUI and Rig (rig.rs) · macOS on Apple silicon**

During an interview, the user clicks **Listen** or double-presses a shortcut while a caller speaks. The panel displays a live transcript, sends one finished question to the user's agent and streams the answer. The user can immediately follow up by typing in the same conversation.

## What to deliver

A working system-audio input for the desktop assistant. The user controls when a question starts. Speech detection or **Send now** finishes it. The app stays ready for another trigger without continuously uploading the call.

**Starting point.** Use a compact, always-on-top GPUI panel with a status strip, transcript, scrollable answer, Listen button and text composer. The chat component accepts a finalized question, streams an answer, supports Stop and resets sessions. For independent testing, use a simulated agent that records synthetic questions in memory and returns a delayed answer. Complete the final walkthrough with a real endpoint.

**Scope boundary.** Capture selected system playback only. Never open the microphone, record screen images, join a call as a bot or alter playback. The selected output may contain several speakers, other tabs and notifications. Speaker identification, isolation of a single browser tab and screen-share exclusion are deferred.

## First-use walkthrough

1. Configure the agent's base URL, model ID, key and system prompt. Verify typed chat first. Add the speech settings and test the selected output with headphones.
2. Start a session. Confirm **Ready**, the source name and a moving local level indicator. Keep the meeting app focused.
3. As the caller asks “How do you handle duplicate deliveries in a queue?”, double-press the shortcut. Watch provisional words update, then read the streamed answer.
4. Type “What if the consumer crashes after the database write?” Trigger another spoken question and choose **Send now** before automatic completion. Both follow-ups should use the same completed context.
5. Pause audio and continue typing. Resume audio, trigger another capture and choose **New session** before it finishes. Confirm that no old transcript, sound or response reaches the new conversation.

## Build 1 · Configure and monitor playback

| Setting | Required behavior |
| --- | --- |
| System audio | Evaluate Core Audio taps on macOS. Default to playback output. Let the user select another device and verify it with a local level meter. |
| Speech service | Start with Deepgram Flux. Select a supported model and language. Store a separate, masked, replaceable and removable speech key in macOS Keychain. |
| Test connection | Use a known sample clip instead of live call audio. Show the transcript or a service-specific failure. Never send this test to the agent. |
| Lead-in | Start with one second of recent audio held in an overwriting memory buffer. Allow zero to disable it. A late trigger cannot recover a whole earlier question. |
| Shortcut | Record and test a key combination and double-press interval. Start at 400 ms. Test mode shows recognition without uploading audio or asking the agent. |

Before first transmission, identify which service receives audio and which receives text. Use encrypted remote connections. Keep raw audio, transcripts and keys out of logs and ordinary files. Explain that the providers control their own retention.

At session start, request system-audio access if configured. Missing credentials or denied permission leave the app in **Text only** with a recovery action. Display readiness, local buffering, active transmission and paused audio distinctly, even when collapsed.

## Build 2 · Capture exactly one question

A click and a valid global shortcut invoke the same action. Recognize two complete presses within the configured interval with a release between them. Ignore single presses and key repeat. On a binding conflict, retain the prior working shortcut. After a successful remap, remove the old binding. Never move keyboard focus for a global trigger.

| State | Behavior |
| --- | --- |
| Ready | Monitor locally. Send no audio to the speech service. A trigger starts a fresh capture tied to the current session. |
| Listening | Show the state immediately. Send the lead-in once, then stream new audio in order. Buffer briefly during connection. Replace provisional words in place without touching the typed draft. |
| Finishing | On a second trigger or **Send now**, stop collecting new audio and ask the service to finish the submitted audio. Wait for final text. Ignore additional triggers while finishing. |
| Waiting for agent | On the first complete, nonempty final transcript, stop uploading and submit once. Automatic completion and manual finish must share the same submission decision. |
| Streaming | Display answer text as it arrives. Allow drafting, disable Listen and Send, and offer **Stop**. Return to Ready or the current paused state after completion. Require another trigger for the next spoken question. |

Use Flux's **EndOfTurn** event for a completed question and **ForceEndTurn** for manual finish. Keep provisional and early predictions display-only. The agent may run tools, so speculative or duplicate requests can repeat an action.

Send the final transcript as an ordinary user message through Rig's streaming Chat Completions path. Include the system prompt, prior completed exchanges and current question once. The speech service receives audio. The agent receives text. Both input modes share the same in-memory history and one active request at a time.

## Build 3 · Recovery and session boundaries

| Event | Required result |
| --- | --- |
| Cancel or no speech starts within 8 seconds | Stop transmission, discard the unsent question and return to Ready. Make no agent request. |
| Capture reaches 90 seconds, connection drops or finalization fails | Stop capture. Offer available text for review with explicit **Send** or **Discard**. Preserve any existing typed draft. If no text exists, offer a fresh capture. |
| Pause audio | Cancel unsent audio, release the source and clear the buffer. Keep typed chat and an already streaming answer active. Resume only on request. |
| Output disappears or permission is revoked | Stop capture and identify the affected source. Offer device selection or permission recovery. Never silently switch to another source. |
| Agent stream fails or the user presses Stop | Mark the answer incomplete, omit the interrupted exchange from future context and offer deliberate retry. Never automatically resubmit the transcript. |
| New session, End session or quit | Invalidate pending work before clearing buffered audio, transcripts, drafts and chat. Ignore late callbacks. Only New session starts another conversation. Preserve saved preferences. |

## Acceptance checklist

- [ ] **Routing.** Test speakers, wired and Bluetooth headphones and a non-default meeting device. Verify no microphone access, playback interruption, idle upload or silent fallback after device loss.
- [ ] **Trigger.** Test the button and shortcut from another focused application. Check single press, held keys, remapping and conflicts. Collapse the panel mid-capture and confirm the status remains visible.
- [ ] **Accuracy and duplicates.** Replay short and multi-part questions with natural pauses. Verify the first and last words. Race Send now against automatic completion. Count one agent request per completed question and zero for silence or cancellation before submission.
- [ ] **Continuity.** Run the spoken → typed → spoken walkthrough. Reset separately during capture, finishing and answer streaming. Inject delayed events and confirm they cannot affect a new session.
- [ ] **Recovery.** Deny permission, remove the headset, interrupt transcription and simulate an agent failure. Confirm typed chat remains available, recoverable text survives and no request repeats automatically.

### Timing checks

These are proposed targets. Measure at least 100 turns across both input modes. Record the Mac, network, speech model and agent endpoint. Report median and 95th percentile by input mode. Separate cold starts, warm requests and tool-using requests. Track time to final transcript separately from the agent's response time.

| Interval | Proposed p95 |
| --- | ---: |
| Recognized trigger to visible Listening state | 100 ms |
| First speech after trigger to provisional words | 1 s |
| Last spoken word to first visible answer text, warm agent without tools | 2.5 s |
| Typed Send to first visible answer text, warm agent without tools | 1.5 s |
| First received text fragment to display, either input mode | 100 ms |

[Product requirements](../requirements.md) · [Plan 1 · Floating panel](01-floating-panel.md) · [Plan 2 · Typed chat and sessions](02-typed-chat-and-sessions.md)
