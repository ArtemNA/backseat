# Backseat in a browser

Voice, chat, watching and streams on a phone, a Mac or Linux, installed from a link or just opened.
"Add a phone" is in the app 0.6 and later.

What is here:

- `index.html`, `src/main.js`, `src/install.js`, `src/strings.js`: the page that installs it (a
  button on Android, the steps on an iPhone or iPad). On Windows it has the app to download and
  `icons/page.svg`, a code with the page's address; on a Mac or Linux it opens
  in the browser, with a new profile or one brought along, and installing is a choice: the browser's
  own question where it has one, else how to do it, and nothing once it is installed.
- `src/signin.js`: this phone gets the profile of a PC with Backseat by the code that "Add a phone"
  shows there (`crates/chat/src/handover.rs`).
- `src/touch.js`, `src/swipe.js`: a tap on the stream stays with it; a swipe from the left edge does
  what the "back" button of the screen does, and nothing where there is none.
- `src/desktop.js`, `desktop.css`: a computer's screens, laid out as the Windows app's
  (`crates/app-gpui`), over what `src/app.js` does.
- `src/app.js`, `src/dom.js`, `rooms.css`: the screens: rooms and private chats, everyone, settings
  (the tabs at the bottom), a room's chat with the stream over it, members, search; and panels from
  the bottom: voice, volumes, the stream's quality. One at a time on a phone, side by side on a
  tablet. The stream is one element over all of them: in its room, in a small window over another
  screen, or on the whole screen.
- `src/backseat.js`: what they show and do, with no screen in it: every saved room, the chats, what is
  not read, voice in one room, one watched stream, and giving way to the person's other device.
- `src/voice.js`, `src/watch.js`: who is in voice, and watching a stream (another format when the one
  that comes does not show).
- `src/stream.js`: our own stream: who watches, what each of them gets (never more than was chosen here),
  the pause. At most 3 people on direct connections and 1 over the server's relay, there at most
  720p30 and 4 Mbit/s: a browser encodes and sends for each viewer apart. A page that watches is told
  why nothing comes (`s/state`), and the app from 0.6.0-beta.4 on; an older one waits.
- `src/camera.js`: the phone's camera for it, front or back, and the picture sent while it is paused.
  A phone takes the camera from a page out of sight, so the stream is paused then.
- `src/screen.js`: a Mac's or Linux's screen, window or tab for it. The whole system's sound is taken only
  where the browser leaves the page's own out of it (`restrictOwnAudio`): the room would hear itself.
- `src/invite.js`: invites, as the app reads and makes them, and one the page is opened with (`#join=` and the
  invite's link, from the button on the server's page); it waits up to an hour for a profile.
  The room's secret stands after the `#` of the link (`#k=`), which a browser does not send to the server.
- `src/room.js`: a place in a room on the signaling server, taken back after a break.
- `src/lines.js`: all rooms on a server over one connection, as a browser opens only one at a time
  (`crates/protocol/src/many.rs`); to an older server, one for each.
  `src/early.js` begins it before the rest of the page is loaded.
- `src/links.js`: the one connection with each member, as `crates/media` makes it.
- `src/loudness.js`: voice and the stream each as loud as set, on an iPhone too.
- `src/starts.js`: how often the page may start and reload by itself.
- `src/zoom.js`: no zoom, as in an app.
- `src/idle.js`: who stepped away, and whether this person did; whether the page is in front of them, or
  their phone is told of what comes.
- `src/times.js`: for how long who is in voice or streams, as the members tell each other.
- `src/signed.js`: who a member is before any link with them, by what they signed.
- `src/relay.js`: the server's relay (TURN) and who goes over it, by the rules of `crates/media/src/chat/relay.rs`.
- `src/sdp.js`: what has to be rewritten between a browser's SDP and the app's.
- `src/chat.js` and `pkg/` (made by `build.sh` from `crates/chat-web`): the chat, the app's own engine
  in WebAssembly, its history kept by the browser (`src/kept.js`).
- `src/files.js`: the chat's files, both ways, on the disk (`src/filestore.js`) and never whole in
  memory; `src/picture.js`: what of them shows here, and that a picture comes by itself only
  from the people and rooms allowed. An iPhone saves one of at most 150 MB: its share
  sheet takes the whole file into memory.
- `src/push.js`, `src/pushed.js`, `sw.js`: notifications while the app is closed. A member's app or
  page encrypts each for the phone (`crates/chat/src/push.rs`); a page's go through the signaling
  server (`POST /push`), as push services take none from a page.
- `src/streamlog.js`: what a watched stream did here in the last 15 seconds, to copy and send when
  it does not show. Nothing in it says who or where: no addresses, names, rooms, keys or messages.
- `src/update.js`, `src/shipped.js`, `src/build.js`, `sw.js`: updates. `publish.mjs` puts a build
  into the folder that is published, with a number and the hashes of its files. A phone downloads
  the next build whole, beside the one it runs, and takes it at the start or after a minute away;
  in voice, watching, sending a file or with text not sent it only says that there is one.
- `src/profile.js`: the app's profile file, in and out.
- `src/qr.js`: a QR code through the camera: a PC's profile or a room's invite.
- `check.html`: tries a phone's microphone behind a locked screen, its camera, a room and
  notifications (`check-sw.js`); gives a report to copy. Not a part of the app.
- `sw.js`, `manifest.webmanifest`, `icons`: what a browser needs to install it.

What is not: the volume of one person, streaming a phone's screen (its browser gives it to no page).

No packages from npm; the chat's engine is built with `./build.sh` (what it needs is said there).
Tests, with Node 22 or newer (the engine's are left out when it is not built):

    cd web
    node --test

`links.js` and the camera need a real browser, and the app on the other side.
