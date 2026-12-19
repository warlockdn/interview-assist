# Interview Assist · Floating panel

**Plan 1 of 3 · Standalone desktop UI · Rust and GPUI · macOS on Apple silicon**

During a call, the user needs to read a short answer over a meeting window while continuing to type in another app. Build the panel and prove that interaction with a repeatable offline preview. This is the first project milestone and has no dependency on an existing codebase, service or account.

## What to deliver

A launchable desktop app with one compact, translucent window. It stays above ordinary apps, accepts a local draft, displays a simulated transcript and answer, and remembers the user's layout. Include launch instructions and a way to replay the preview from inside the panel.

**Scope boundary.** Keep real sending, agent connections, session history, audio capture, transcription services and global shortcuts for later plans. This build makes no network requests and requests no microphone, screen or system-audio access. Screen-share exclusion is deferred. Assume the panel can appear in a recording.

## First-use walkthrough

1. Launch the app over a meeting window. The panel opens expanded with **Preview** in the header, an empty draft and **Play sample** in the body.
2. Drag it away from the speaker's video. Click **Play sample**, switch to an editor and continue typing.
3. Watch the sample question resolve into a final transcript. The answer appears progressively without moving the editor's cursor.
4. Scroll back, collapse the panel and expand it again. The sample keeps running and the earlier reading position is preserved. Choose **Jump to latest** to catch up.
5. Adjust the appearance, move the panel and relaunch. The layout returns with an empty preview and draft.

## Build 1 · Window and layout

Use a borderless GPUI window. Start around **360 × 240 logical pixels**. The other values below are proposed starting points to validate on the target Mac.

| Area | Contents | Behavior |
| --- | --- | --- |
| Header | Drag area, status, settings, collapse, session menu | Remains visible. Drag only from unused header space. Buttons never start a drag. |
| Reading area | Sample action, compact question, answer and **Jump to latest** | Occupies remaining height. Wrap long text and scroll vertically inside the panel. |
| Footer | **Listen**, draft field and **Send** | Keep Listen and Send disabled with an explanation. Accept local edits without submitting. |
| Collapsed strip | Drag area, status and expand button | Keep the expanded width. Hide the reading area and footer. Preserve draft, playback and expanded bounds. |

- Place the first window near the upper-right of the active display, inside the usable area. Support edge and corner resizing. Start with a minimum expanded size of **320 × 200**. Keep the header and footer usable at the minimum size.
- Test pinning above unrelated apps early. Check ordinary windows, macOS Spaces and full-screen apps separately. Record any full-screen exceptions.
- Only deliberate interaction focuses the composer. Incoming updates, display changes and playback completion must never bring the app to the foreground. Keep standard selection, paste, undo, input-method composition and **Shift+Enter** for a newline. **Enter** must never send in preview.
- Give icon buttons accessible names, keyboard focus indicators and tooltips. Pair status icons with text. Keep the session menu disabled in this milestone.

## Build 2 · Appearance and recovery

Open **Appearance** inside the same panel. Apply changes immediately and let **Escape** return to the previous view without clearing the draft or stopping playback.

| Preference | Proposed default | Rule |
| --- | --- | --- |
| Backdrop opacity | 0% | Adjust the neutral backdrop from 0% to 100%. Keep active text, icons and focus indicators opaque. |
| Reading font | 14 logical pixels | Adjust from 12 to 20. Reflow text without resizing the window. |
| Reset position and size | First-launch bounds | Move to the current display and restore the initial size. Keep font and opacity. |

Save only the display, expanded position and size, opacity and font size locally. Never save drafts, sample progress or conversation text. When a display disconnects or scaling changes, move the panel within a connected display's usable area. Fall back to defaults for missing or invalid preferences. Saving the collapsed strip's height must never overwrite the expanded height.

## Build 3 · Offline preview

Use one local sample that can be replayed without restarting. Keep playback separate from the view so later audio and agent events can update the same transcript, answer and status areas.

| Status | What appears | Transition |
| --- | --- | --- |
| **Preview** | “Try a sample question” and **Play sample** | Start on click. Keep the draft untouched. |
| **Sample question** | “How would you handle duplicate…” becomes “How would you handle duplicate deliveries in a queue?” | Replace provisional text in place. Keep one final question. |
| **Waiting** | Final question and a short waiting indicator | Remove the indicator when the first answer fragment appears. |
| **Sample answer** | “Make the consumer idempotent.” Follow with numbered steps covering message IDs, atomic writes, retries and acknowledgements. | Reveal text over roughly 15 seconds. Include enough detail to scroll at the default size. |
| **Complete** | Final question, answer and **Replay** | Replay clears only the previous sample and starts one new playback. |

Follow new text while the reader is at the bottom. When they scroll up, hold the visible passage steady and show **Jump to latest**. Resume following when they click it or scroll back to the bottom. Preserve that choice across collapse and expansion. Playback cannot start twice from repeated clicks.

## Acceptance checklist

Run these checks on the target Mac. Record the macOS version, display setup and any observed limitations.

- [x] **Offline launch.** Disconnect the network and launch with no credentials. Play and replay the sample without a permission prompt, duplicate transcript or stale text.
- [x] **Focus.** Type continuously in an editor during playback. Every character lands in the editor. Click the draft field, enter a multiline draft and verify that playback never clears or submits it.
- [x] **Layout.** Resize to the minimum, select the largest font and try a long unbroken word. The panel stays fixed in size, controls remain reachable and text wraps without horizontal scrolling.
- [x] **Reading.** Scroll up during playback, collapse, wait and expand. Verify the same passage is visible. Jump to latest and confirm playback advanced while collapsed.
- [ ] **Recovery.** Move to a second display, disconnect it, then relaunch after collapsing. Verify usable expanded bounds, saved appearance and an empty draft. Reset geometry and confirm the font and opacity are unchanged.

The milestone is complete when the offline walkthrough and checks pass. The next milestone replaces sample playback with typed requests and streamed responses from the user's agent.

### Verification log

Tested on an Apple M1 Mac running macOS 27.0 (26A428) with one built-in 2560 × 1600 Retina display.

| Check | Observed |
| --- | --- |
| Offline | Launched the signed app with fresh preferences and process-level network access denied. Played and replayed the sample. No prompt, duplicate question, or stale answer. |
| Pinning and focus | Started playback above an ordinary TextEdit window and again in its full-screen Space. TextEdit received keystrokes during both runs. Native draft checks covered selection, paste, undo and redo, marked-text composition, and Shift+Enter. Plain Enter left the draft unchanged. |
| Layout | Dragged by the header and resized by a side and corner. At 320 × 200 and a 20 px reading font, the long message ID wrapped, the controls stayed reachable, and the answer scrolled vertically. Keyboard focus moved between controls. |
| Reading | Scrolled up while the answer streamed, collapsed, and expanded to the same passage. Jump to latest caught up. Replay replaced the question and preserved the draft. |
| Recovery | Relaunched from a collapsed strip and verified restored appearance, expanded size, and empty draft. Reset restored the initial bounds and preserved 70% opacity and 20 px type. Unit tests cover clamping to a usable area and invalid saved fields. Physical display disconnect and scaling changes remain unverified on the single-display setup. |

[Product requirements](../requirements.md) · [Plan 2 · Typed chat and sessions](02-typed-chat-and-sessions.md)
