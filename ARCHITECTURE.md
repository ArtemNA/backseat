# Architecture and code rules

What to keep to when changing Backseat's code. The first part already holds; do not break it. The
second is where the code is going: new code follows it where it can, and old code moves over when
it is being changed anyway, not in one big rewrite.

## What already holds

- **One person's trouble stays theirs.** A viewer with a slow network, a failing decoder or a lost
  connection must not be felt by the streamer or the other viewers. A viewer may ask for less
  quality than the streamer set, never for more.
- **A server never sees what people share.** The signaling server knows who is in a room and passes
  on what a connection needs. Chat, files, voice and video go between the apps, and where they
  need a server's help (a TURN relay, a phone's notification) it passes them on encrypted.
- **Older versions keep working.** Backseat talks to 0.5 and newer, and 0.5.4 is the stable one
  people have. A new message or field must be one that an older app can ignore; try the change
  with 0.5.4 on the other side.
- **What another person's app sends is checked** before it is used: its size, its form, and who it
  is from. Limits live beside the types they protect (`MAX_...`).
- **Nothing is downloaded unasked.** A file comes by itself only when the user has allowed its
  author or the room, and then only a picture of up to 5 MB. A "no" to any of them, or to the
  server, wins.
- **No secrets in logs**: no passwords, tokens, keys or message texts. Logins in addresses are
  masked by `media::logfile::redact`.
- **Nothing hides under a video.** A video is a window of its own above everything drawn in the
  app's window, so tooltips (`tip`), menus and dialogs (`dialog_window`) open in windows of their
  own too. A test refuses a plain GPUI tooltip.
- **Every text of the Windows app is in `strings.json`**, in English, Ukrainian and Russian. A test
  fails when one is missing. Code, comments, logs and commits are in English.
- **A new test is seen failing first**, on a version of the code with the fix taken out. Where that
  is worth repeating, a `STREAMER_DEBUG_...` variable switches the old behavior back on ("the
  spoiled variant"). A check is not loosened only to make it pass.
- **Dependencies must fit the license.** No library under a GPL-only license (`tools/bundle.ps1`
  refuses such crates); LGPL ones stay separate DLLs. Whatever is shipped is listed in
  [THIRD-PARTY.md](THIRD-PARTY.md).

## Where the code is going

### The UI thread only runs the UI

Disk, network, devices, and any lock that such work holds stay off the UI thread. A click starts
the work in the background, and the answer comes back to the UI when it is ready.

*Today:* slower calls already run in the background (`core::in_order`, GPUI's background
executor). Some file reads are still on the UI thread, see the next rule.

### Drawing only draws

`render` and everything it calls turn the state they are given into elements. They read no files,
ask the system for nothing and start no actions. What a frame needs (a file's size, a picture's
dimensions) is found out beforehand, in the background, and kept in the state.

*Today:* the chat still looks at files while it draws, for the sizes and dimensions of
pictures and attachments.

### Actions wait in a queue by what they change

- **A queue belongs to the thing that changes**, not to the button: "voice", "the chat of this
  room", "the settings file". Turning something on and turning it off go to the same queue, from
  wherever they are asked, so they never overtake each other.
- **A queue works in one of two ways.** *Every action, in order* is for what must not be lost,
  such as messages. *Only the latest* is for switches: a newer action replaces the one still
  waiting, so five quick clicks do not run five times.
- **Different queues run side by side.** A slow action holds up only its own queue.
- **An action never waits for another queue**, or two of them can block each other for good.
  Actions that depend on each other's order belong in one queue.

*Today:* `core::in_order` is a single queue for voice settings, the microphone test,
leaving voice and ending a stream, so a slow call there holds up the others.

### One place for the app's file paths

Where Backseat keeps its files (settings, chat, logs, crash records) is decided in one module, and
the rest of the code asks it.

*Today:* several modules still build paths under `%LOCALAPPDATA%\Backseat` on their own. Do not
add another.

### Windows calls stay in their own modules

Calls into the operating system sit behind functions that say what they do, in modules made for
that. The logic around them does not know which system it runs on, so another system can be added
later without rewriting it.

*Today:* `protocol`, `server` and `nat` are free of Windows calls. In `media`, `backseat-core`
and `app-gpui` they are still spread over many files.

### Shared controls instead of copies

Buttons, switches, menus and dialogs come from `gpui-kit` or from the shared parts in
`crates/app-gpui/src/ui.rs`. A look they lack is added there, not as a copy in the screen that
needs it.

*Today:* mostly so; a few controls still live in the screen that uses them.

### Tests stay in temporary folders

A test never touches the real profile, chat or settings of the person who runs it. It works in a
temporary folder of its own, which is removed at the end, also when the test fails.

*Today:* tests already use the system's temporary folder, but many clean up by hand, so a
failed one leaves files behind.
