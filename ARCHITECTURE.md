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
- **A room is on one server at a time.** Servers may work as one group (`crates/server/src/group.rs`):
  the home of a room is in its code, any server says where the room is now, and the app goes there
  (`media::group`, `web/src/group.js`). Only the user's own server, or one they agreed to, may send them.
- **What another person's app sends is checked** before it is used: its size, its form, and who it
  is from. The limit comes before the memory is taken: a small picture file can unpack into
  gigabytes. Limits live beside the types they protect (`MAX_...`).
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
- **A test checks what reaches the person**, not a step on the way: a sound level can be right
  while the speakers are silent.
- **Dependencies must fit the license.** No library under a GPL-only license (`tools/bundle.ps1`
  refuses such crates); LGPL ones stay separate DLLs. Whatever is shipped is listed in
  [THIRD-PARTY.md](THIRD-PARTY.md). Update crates by name (`cargo update <crate>`) and read what
  changed in `Cargo.lock`.

## Where the code is going

### The UI thread only runs the UI

Disk, network, devices, and any lock that such work holds stay off the UI thread. A click starts
the work in the background, and the answer comes back to the UI when it is ready.

- `cx.spawn` runs on the UI thread: it waits for the work and applies the answer. The work itself
  goes to `cx.background_executor()`, and an endless loop gets a thread of its own.
- An answer may come late, when another chat or room is already open. Check that it is still
  wanted where it goes.
- Hold no lock during a call that sends a message to a window (`SetParent`, `GetWindowTextW` on
  our own window). From another thread it waits for the UI thread, which may want that lock.

*Today:* slower calls already run in the background (`core::queue`, GPUI's background
executor). In `app-gpui`, files are read and written in `disk`, called from the background only;
a test refuses them anywhere else. What goes to the disk says so (`chat::ui_thread::disk`), and
on the window's thread that puts "ui: disk work on the window's thread" in the log.

### Drawing only draws

`render` and everything it calls turn the state they are given into elements. They read no files,
ask the system for nothing and start no actions. What a frame needs (a file's size, a picture's
dimensions) is found out beforehand, in the background, and kept in the state.

*Today:* so in the chat: what it draws of files is in `ChatPanel::looks`, found with the messages
and again every two seconds while it is drawn.

### Actions wait in a queue by what they change

- **A queue belongs to the thing that changes**, not to the button: "voice", "the chat of this
  room", "the settings file". Turning something on and turning it off go to the same queue, from
  wherever they are asked, so they never overtake each other.
- **A queue works in one of two ways.** *Every action, in order* is for what must not be lost,
  such as messages. *Only the latest* is for switches: a newer action replaces one of the same
  kind still waiting, so five quick clicks do not run five times. Muting never throws out a
  waiting "join voice". Such an action says the state wanted ("on"), not "the other one".
- **Different queues run side by side.** A slow action holds up only its own queue.
- **An action never waits for another queue**, or two of them can block each other for good.
  Actions that depend on each other's order belong in one queue.
- **A failed action stops nobody else.** After an error or a panic the queue goes on, and the
  screen shows what is really so.

*Today:* the queues are in `core::queue`: `add` for every action in order, `latest` for only the
latest of a kind, `wait` for a caller that needs the answer. The voice, our stream, the settings
file, the file rights and what we send to each chat have theirs, inside the calls that change
them (`core::leave_voice`, `go_live`, `state_update`, `chat_send`), so a caller cannot go around
them. What comes back by itself after a lost connection (`come_back`) and the rejoin after a
microphone change still run beside the voice's queue, and check for themselves that they are
still wanted.

### A failure stays small

- **A panic in background work must not close the app.** GPUI does not catch one in a background
  task, and on Windows it ends the whole process. Work on data from others (pictures, links,
  files) is wrapped in `catch_unwind`. A lock held at a caught panic is poisoned: the next
  `lock().unwrap()` on it panics too.
- **Every network call has a time limit**, and every background thread something that ends it.
- **Errors are seen**: on the screen when the person can do something about it, in the log always.

*Today:* so in `app-gpui`: its background tasks start with `background::run` or
`background::start`, which make a panic an error, and a test refuses one that does not. A
panic with a lock held is still felt later, by whoever locks it next, and one on the UI thread
closes the app.

### Saved files survive a bad moment

A file is written whole beside the old one and then renamed over it, by one writer at a time. One
that is there but cannot be read (locked, damaged) is never written over with defaults: it is
read again, or a copy is put aside first. A field it does not know is skipped, a missing one has a
default.

The new file is on the disk (`sync_all`) before the rename, or a power cut leaves an empty one.

*Today:* so for the chat's key, the file rights, and the settings and rooms (`state.json`); of
these only `state.json` waits for the disk.

### One place for the app's file paths

Where Backseat keeps its files (settings, chat, logs, crash records) is decided in one module,
`media::paths`, and the rest of the code asks it. A test refuses `LOCALAPPDATA` anywhere else.

### Windows calls stay in their own modules

Calls into the operating system sit behind functions that say what they do, in modules made for
that. The logic around them does not know which system it runs on, so another system can be added
later without rewriting it.

*Today:* `protocol`, `server` and `nat` are free of Windows calls. In `app-gpui` they are all in
`system.rs` and `system/`; everything under the window asks `media::platform`, apart from the
modules of `media` made for one such job (drawing the video, crash records, other apps' sound).
Tests refuse them anywhere else.

### Shared controls instead of copies

Buttons, switches, menus and dialogs come from `gpui-kit` or from the shared parts in
`crates/app-gpui/src/ui.rs`. A look they lack is added there, not as a copy in the screen that
needs it.

*Today:* mostly so; a few controls still live in the screen that uses them.

### Tests stay in temporary folders

A test never touches the real profile, chat or settings of the person who runs it. It works in a
temporary folder of its own, which is removed at the end, also when the test fails.

*Today:* `chat::test_folder::Folder` is such a folder: it goes with the test. The tests of
`backseat-core` cannot reach the person's own files even by mistake (`test_paths.rs`).
