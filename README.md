<p align="center">
  <img src="crates/app-gpui/icons/icon.png" width="112" alt="Backseat icon">
</p>

<h1 align="center">Backseat</h1>

<p align="center">
  Stream your game to friends, straight from your PC to theirs.<br>
  Low latency, hardware encoding, no media server.
</p>

<p align="center">
  <b>English</b> · <a href="README.uk.md">Українська</a> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  <a href="../../releases/latest"><b>Download for Windows</b></a>
</p>

<p align="center">
  <b>Try it now:</b> <a href="https://streamer-signaling.onrender.com/j/TWTG-M4VC-THR7?title=Backseat%20testing&amp;#k=ZN8STGD6AMKGGAS43K8B5H1JRS">Backseat testing</a> is a public room on our public test server, open to everyone.<br>
  Want a room or a server of your own? <a href="../../issues">Ask for one</a>.
</p>

![Watching a friend's stream](.github/readme/watching.png)

<sub>The game in the pictures is [SuperTuxKart](https://supertuxkart.net), a free game ([credits](THIRD-PARTY.md#the-pictures-in-the-readme)).</sub>

## What it is

Backseat is a Windows app for watching each other play. It looks and feels like a small
Discord server: rooms on the left, the stream you watch in the middle with the room's chat
over it, the chat history or the people on the right. Anyone in a room can go live, anyone
can watch, several streams at once, and everyone can talk in the room's voice chat and
write in its chat.

The video goes **directly** from the streamer's computer to each viewer. Nothing in
between stores or re-encodes it, which keeps the delay low (tens of milliseconds on a
good connection) and the picture as sharp as your upload allows.

## Features

- **Rooms by invite.** Create a room, send the invite link. Only people with the invite
  get in; someone who has just the code waits until you let them in. Your rooms stay in the list on the left.
- **Voice chat** in every room: echo cancelling and noise suppression (speakers work, no
  headset needed), voice activity or push-to-talk, a volume for each person, mute anyone
  just for yourself, see the delay to each person, your microphone and speakers in the
  settings. The voice goes directly between you, as the video does.
- **Works behind a strict NAT too** (symmetric NAT, a provider's shared address, CGNAT).
  When two computers cannot reach each other directly, Backseat punches a hole through the
  NAT by itself, in a few seconds, with no relay server: the video and voice still go
  straight between you. This works when only one of you is behind such a NAT; when **both**
  are (often both on mobile internet), it may not connect (not tested), unless the server
  has [a relay](#a-relay-for-people-who-cannot-connect-directly-optional).
- **Rooms keep going in the background.** Switch to another room while you watch, stream
  or talk: your stream, the video you watch and the voice go on, and are there as they
  were when you come back. Such a room has a green dot on the left. Every room in your
  list stays connected, so switching is instant; there the others see you as
  *In another room*.
- **Invisible in a room, or offline there.** The room's menu (a right click on it) has both.
  *Invisible here*: chat and notifications go on, and the others do not see you in the list,
  until you join voice, stream or watch. *Go offline here*: no connection at all, until you
  open the room. The server and the members' apps still know that an invisible one is there;
  with someone on 0.6.0-beta.5 or older the chat waits until you are visible.
- **Comes back by itself.** After a lost connection (up to 10 minutes) you are back in the
  room, in voice and at the stream you watched, and your own stream goes on. After a crash
  or an update (up to 5 minutes) too, except your own stream.
- **Sharp and smooth.** 720p, 1080p or 1440p at 30 or 60 fps, 2 to 50 Mbit/s, encoded on
  your graphics card (NVIDIA, AMD or Intel) in AV1, H.265 or H.264.
- **Each viewer chooses.** Viewers can ask for less than you stream (for a slow
  connection), never more. One viewer's slow internet never slows the others down.
- **A screen or one window**, with all sound, only that program's sound, or none.
- **A look before you watch:** point at someone live and a small still picture of just what
  they stream comes up, a new one every 30 seconds at most. It can be turned off in the
  settings, for your own stream.
- **Change the stream while live:** another window, resolution, frame rate or bitrate, and
  nobody has to reconnect.
- **The stream comes first:** it fills the window's middle, new chat messages float over
  the picture for a few seconds and the message box stays under it. **Theater** (T, or its
  button) gives the stream the whole window, chat included. Several streams share the
  middle side by side or as a grid; the one you click is the one you hear.
- **Smooth on Wi-Fi:** frames are shown at the pace they were captured, and a reserve of up
  to 0.4 s waits out the moments when the streamer's network holds the stream back, picture
  and sound together. It grows only on a network that needs it; a longer-delay mode (up to
  1 s) is offered when the stream still freezes often.
- **Comfortable to watch:** video inside the app or in its own window, fullscreen with
  zoom, volume and mute right on the video, a quality badge (F3) and plain stats (Shift+F3):
  how long the picture takes from the streamer's screen to yours and why. Stream volume up
  to 200 %, and a *Chat only* tab that keeps the stream playing behind a bar.
- **Chat in every room**, peer to peer like the video: no server keeps your messages.
  Formatting, code blocks with a copy button, link previews, files and pictures, replies,
  private chats and search. History is kept for 30 days on each computer.
- **Protected:** chat and files are sealed with a post-quantum key exchange (X25519 +
  ML-KEM-768) and signed keys; every connection checks the other side's certificate. An invite
  link carries a secret that is not sent to the server, and in a room that has one, someone new without
  it waits for your *Trust*. To be sure who is there, compare the **security code** with them in a call or
  in person: *Security code* in their card. Someone new under a name already known in the room (or
  one that only looks the same) is marked in red, and chat, files, voice and stream between
  you wait for your *Trust*.
- **No file comes by itself:** only pictures up to 5 MB from the people or rooms you
  allowed; anything else waits for your click. Received sound and video play in the app's
  own player.
- **Your game, as in Discord:** Backseat shows the others the game you play (from your
  Steam, Epic, GOG, Xbox or other library), and its button streams that game in one click.
  Shown per room, or turned off everywhere; any one game can be hidden, and any program
  marked a game or not a game.
- **One connection per friend:** voice, streams, chat and files share it, so joining voice
  or opening a stream starts at once, and after a network drop it all comes back together.
- **Themes:** Dusk (the default), Slate, Graphite, Mocha and the classic look.
- **Light:** a native window drawn on the graphics card and no browser engine inside; the
  video plays in a process of its own, so a crash there does not take the app down.
  It needs nothing else installed.
- **Stays out of the way:** it starts with Windows, with its window open or straight in the
  tray (or not at all, if you turn that off), and closing the window keeps it there. It updates itself.
- **Remote control:** an optional local API lets a phone, a Stream Deck or a script join
  rooms and voice, mute, start a stream and watch ([API.md](API.md)). Off by default.
- **On a phone too:** voice, chat with files, your friends' streams and notifications in a
  web app for iPhone, iPad and Android, as the same person as on your PC (see
  [below](#on-a-phone-or-tablet)).
- **Direct connection (beta):** two people can connect with no server at all (see below).
- In **English, Ukrainian and Russian**.

| The chat history beside the stream | Theater |
| --- | --- |
| ![Chat with a picture, a code block and a file](.github/readme/chat.png) | ![Theater](.github/readme/theater.png) |

## Get started

1. Download `backseat-setup-X.Y.Z.exe` from [Releases](../../releases/latest) and run it.
   It installs for your Windows user only, no administrator rights needed.
   Windows SmartScreen may warn that the installer is not signed: choose
   *More info → Run anyway*.
2. Start Backseat and pick how to connect:
   - **A room on a signaling server** (the usual way, any number of people), or
   - **Connect directly, with no server**, for two people.

### Rooms

A room needs a **signaling server**: a tiny service that tells the people in a room about
each other. No video goes through it. You can [run your own](#run-a-signaling-server) in a
few minutes, for free, or use one a friend runs.

1. Enter the server address (like `wss://your-server.example.com/ws`) in
   *Settings → For developers*, or on the join form.
2. *Create a room*, give it a name, and press the invite button next to the room name to
   copy the invite. Send it to your friends; the link opens Backseat right in that room.
3. Press **Start streaming**, pick a screen or a window, and go live. Friends press **Watch**.

If the connection to the server drops for a moment, Backseat reconnects on its own and
streams go on.

### Direct connection (beta)

For two people, with no server at all. You swap two texts once, through any messenger:

![Direct connection](.github/readme/direct.png)

1. You: *Connect directly, with no server* → **I invite** → *Make the invite*, and send the text to your
   friend.
2. Your friend: *Connect directly, with no server* → **I have an invite**, pastes it, presses
   *Make the answer* and sends that text back.
3. You paste the answer and press *Connect*. Done: either of you can now go live and the
   other can watch, both at once too, chat, and talk: *Join voice* in the side panel, as
   in a room (both of you need 0.2.27 or newer for voice here).

Instead of each long text, Backseat also shows a **short code** like `K7Q2-9XMB` that
works for 5 minutes; send whichever is easier, the other side pastes it the same way.
For those 5 minutes the text is kept on a small server; untick *Make a short code* to
use only the full texts. When that server does not answer, you just get the full text.

Good to know before you use it:

- **Only two people.** For more, use a room.
- **No reconnection.** If the connection drops (Wi-Fi hiccup, sleep, a network change),
  it ends, and you swap the texts again.
- **One use.** An invite works only once, and only while the app that made it stays open.
- **The texts contain your network addresses.** Send them only to the person you want to
  connect with.
- **Behind a provider's shared address (CGNAT)** it works when the other side is behind an
  ordinary home router: Backseat punches a hole through the NAT (both of you need 0.2.27
  or newer), waiting up to 5 minutes for the other to paste. When **both** sides are behind
  such addresses (often both on mobile internet), it may not connect. The same goes for
  rooms, since the video always goes directly between the two computers.
- **Nothing is saved:** a direct connection does not appear in the rooms list.

## On a phone or tablet

*"Add a phone" on the PC is in Backseat 0.6 and later.*

A web app, with nothing to get from a store: **<https://artemna.github.io/backseat/>**. It
joins the same rooms, connects directly to the others as the PC app does, and has voice, chat
(rooms and private, with files) and watching streams.

**Install it.** Open the address on the phone:

- *iPhone, iPad* (in Safari): **Share** → **Add to Home Screen**, leave *Open as Web App* on,
  then open Backseat from the Home Screen. Notifications work only there (iOS 16.4 or newer).
- *Android* (in Chrome): press **Install**, or choose *Install app* in the browser's menu.

**Sign in as yourself.** The phone becomes you: the same key, rooms and chats.

1. On the PC, with a room open or saved: *Settings → Profile → Add a phone*. A QR code shows
   for 2 minutes. Show it to nobody and do not stream it.
2. On the phone: *Sign in with a QR code*, point the camera at it.
3. On the PC, say yes. The profile goes straight from the PC to the phone, encrypted; the
   server does not see it.

If the server refuses, the app says so: see [Phones and your server](#phones-and-your-server).
Without the QR code, *Settings → Profile* on the PC saves the profile to a file that the phone
can open (*Use a profile file*). That file holds your secret key: delete it afterwards.

**No Backseat on a PC?** *Create a new profile* on the phone, then your name and an invite link from
a friend. That profile is only on the phone: save its file when the app offers to. If you do have
Backseat on a PC, use the QR code: a new profile is another person to your friends.

**Join a room by its invite.** On the phone press *+*, *Scan a QR code*, and point it at the code on
the invite's page, open on a computer. A link you got on the phone itself: on Android its button
opens Backseat with the invite; on an iPhone no link can open the app, so copy it on that page and paste it after *+*.

**One profile, two devices.** The others see one person. Chat works on both, and they give
each other what one of them missed when both are online. What you read on one is read on the
other, and a message nobody has yet can be cancelled on either (both on 0.6 or later). Voice and watching are on one at a
time: the one that started last has it, and the other leaves by itself. You are asked first.

**Notifications** come while the app is closed: the installed app asks about them once, when you
have signed in, and they can be turned on and off in its *Settings*. Private messages and messages
in rooms, and if you turn them on there, a stream that started and someone
first in voice. Each is encrypted for
your phone, and sent by the app of the member who wrote or started it.

**Over a relay (TURN).** On mobile data a direct connection is often impossible. If the server has
a [relay](#a-relay-for-people-who-cannot-connect-directly-optional), the phone uses it just as the Windows app does, by the server's
settings: only when nothing direct works or at once, for what the server allows, and back to a direct
connection once there is one: they look for it at least every ten minutes, or every hour if it keeps breaking. The app then shows *over the server* beside the person.

**Stream the camera.** In a room press the camera at the top, look, choose the front or the back one, the
sound and the best quality, then *Go live*. Up to 3 people watch at once over direct connections, and one
over a relay that takes [small streams](#a-relay-for-people-who-cannot-connect-directly-optional). With the screen locked or the app in the background the stream is
paused.

What a phone cannot do:

- **Stream its screen.** The browser does not give it to a page.
- **Show every format.** That depends on the phone; one that shows no
  H.265 or AV1 gets another from a streamer with a version that can send it.
- **Speak from a locked iPhone.** Once it is locked you hear the others, but they do not hear
  you until you unlock it. The app keeps the screen on while you are in voice.
- **Save a big file on an iPhone.** Up to 150 MB; a larger video can only be played in the app.
- **Set the volume of one person.** All the voices have one volume and the stream has another
  (tap *In voice* at the bottom, where *Hold to talk* is too).

## On a Mac or Linux

There is no app for them, but the same page works in their browser:
**<https://artemna.github.io/backseat/>**, *Open in the browser*. It looks like the Windows app and has
voice, chat with files, streams and notifications.

- **Stream a screen, a window or a tab:** *Start streaming*, over your name. The browser asks what to
  show; you look at it, choose the best quality, up to 1080p at 60 fps and 20 Mbit/s, and start. Up to 3
  people watch at once over direct connections, and one over a relay.
- **Its sound** goes along where the browser gives it without the room's own voices in it: in Chrome that
  of a tab, and on a Mac (macOS 14.2 or later) of the whole system. Safari and Firefox give none.

- **Got an invite link?** *Open in the browser* on its page brings the invite along.
- **New here?** *Create a new profile*, then your name and an invite link from a friend.
- **Backseat on another device already?** *Use a profile file* (on the PC: *Settings → Profile*),
  or show the QR code of *Add a phone* to the computer's camera. You stay the same person.
- **Save the profile file.** A profile made in the browser is only there, and is lost when the
  browser erases the site's data. Safari may do that after a week without a visit. *Settings →
  Save the profile file*; whoever has that file can write as you.
- **As an app of its own,** if you like: *Settings → Install as an app* (Chrome, Edge, Safari). The
  one Safari puts in the Dock starts empty: open your profile file in it.

A browser gets through fewer routers than the Windows app. When someone cannot be reached
directly, a [relay](#a-relay-for-people-who-cannot-connect-directly-optional) on the server helps; a
stream you watch goes over it only if the server allows all streams.

## Requirements

- Windows 10 or 11, 64-bit.
- To **stream**: a graphics card with a hardware video encoder (most NVIDIA, AMD and Intel
  cards from the last several years).
- To **watch**: any reasonably recent PC. AV1 streams are decoded on the processor when
  the graphics card cannot decode AV1.

## Tips

- **Default settings:** *Settings → Streaming* sets what the go-live dialog picks each
  time; *Settings → Watching* sets the most you want to receive (handy on slow internet:
  a 50 Mbit/s stream then comes to you at your limit right away).
- **Keys:** double click or F11 for fullscreen, Esc to leave it, T for theater, F3 for the
  quality badge, Shift+F3 for the stats. They work anywhere in the window. In full screen the mouse wheel
  over the picture zooms in (up to 4x) and you drag the zoomed picture with the left
  button; the volume is on the video's panel.
- **Voice:** *Settings → Voice* has the microphone, the speakers, voice activity or a
  push-to-talk key, and the threshold above which you are heard (with a live meter).
  Click a person in voice to set their volume, mute them just for you, and see about how
  long their voice takes to reach you.
- **Upload limit:** in the go-live dialog, enter your upload speed; Backseat warns when
  one more viewer would not fit.
- **Still no connection with someone?** Try another network on one side (a phone's hotspot,
  say) or restart your router; strict NATs on both sides are the usual reason.
  Whoever runs the server can also add [a relay](#a-relay-for-people-who-cannot-connect-directly-optional).
- **Logs** for bug reports: *Settings → For developers*, turn on *Developer mode*, *Open the log folder*
  (`%LOCALAPPDATA%\Backseat\logs`). Send the newest files with a description. If
  Backseat closed by itself, `%LOCALAPPDATA%\Backseat\crashes` has a dump of it; it holds
  the app's memory, so send it only to someone you trust.
- **Betas:** *Settings → Updates → Get beta versions* brings new things sooner (they may
  have bugs).

## Run a signaling server

The server is small (`crates/server` in this repository) and needs no special hardware:
it passes a few short messages per connection and no video. The same server works for
any number of rooms, with up to 16 devices in each.

### On a hosting service

Any service that runs a Rust web service from a repository will do:

1. Connect this repository (or your fork of it).
2. Settings:
   - *Build command*: `cargo build --release -p server`
   - *Start command*: `./target/release/server`
   - *Health check path*: `/live`
3. The service sets `PORT`; the server then listens on `0.0.0.0:$PORT`.
4. In Backseat, the server address is `wss://YOUR-SERVICE-ADDRESS/ws`.

### Temporary rooms

A server can also hand out rooms that end by themselves: when the time is up nobody new
gets in and everyone inside is taken out. Set the environment variable
`STREAMER_TEMP_SECRET` on the server to a secret of at least 16 characters, then make a link
with the same secret:

```sh
cargo run --release -p server --bin maketemp -- --hours 24 --title "Friday games" --base https://YOUR-SERVICE-ADDRESS
```

It prints a link like `https://YOUR-SERVICE-ADDRESS/t/XXXX-XXXX-XXXX-XXXX-XXXX#k=…` that opens
like any invite. The server keeps no list: the end time and a signature are in the code. With
`--forever` instead of `--hours` it is a room that does not end, for a server that opens only its
owner's rooms (`STREAMER_OWNER_ROOMS=1`).

### Rooms anyone can make (optional)

*The app takes part in this from 0.7.*

A server that opens only its owner's rooms can also let everyone make their own: set
`STREAMER_OPEN_ROOMS=1` beside `STREAMER_OWNER_ROOMS=1` and `STREAMER_TEMP_SECRET`. The server then
makes the code of each new room and signs it, so a made-up code opens nothing, and it keeps no list:
a room nobody is in takes no space. Friends with 0.6 come by such an invite as by any other.

Before a room is made the server gives the app a small task, solved unseen in a moment. So a request
put together by hand or sent again makes no room, and each few rooms the task gets harder. In a browser
rooms are made only from the pages in `STREAMER_SITES` (origins, comma-separated; without it Backseat's
own web app). This does not stop someone who writes a program out of Backseat's own code.

A room may have a password, set by who makes it. The server checks it and keeps only a signature of it,
in the store of the admin page; without a store a restart loses it, and the room stays shut until its
maker sets one again. Friends need 0.7 for such a room. Your admin page shows neither these rooms' names
and codes nor passwords, only how many people are in, and lets you take a password off or close a room.

One address may make 20 rooms an hour, try 60 wrong codes or 10 wrong passwords a minute and hold 100 connections. Behind a
proxy, as on a hosting service, set `STREAMER_ADDRESS_HEADER` to the header in which it names the
visitor's address (at Cloudflare `cf-connecting-ip`). Take one that the proxy always sets itself: a
header a visitor can send lets them around the limits, and without any nobody is limited.

These rooms do not use the relay, also with `STREAMER_TURN_ROOMS=all`, until you add `open` there.

### The admin page (optional)

For a server that opens only its owner's rooms (`STREAMER_OWNER_ROOMS=1`) there is a page to manage
them: `https://YOUR-SERVICE-ADDRESS/admin`. You make lasting and temporary rooms there, copy their
invites, name, delete and restore them. Whoever is in a deleted room is taken out at once. On a server
that opens any room the page only shows its settings. It never shows keys or passwords, and of the
people in a room only how many there are, without those who are *Invisible here*.

There is no page until you set `STREAMER_ADMIN_PASSWORD`, at least 16 characters. Take a long random
one: the page is open to the internet. After 30 wrong passwords in a minute it takes none until the
minute is over. Use it over HTTPS.

Making rooms needs `STREAMER_TEMP_SECRET`, as above. Rooms made with `maketemp` come into the list
once somebody joins them.

The invite of a room made there has the room's secret, which stays in that browser: the server does
not get it. An invite copied in another browser has none, and who comes by it has to be let in.

The list is kept in memory. To keep it over a restart, make a Workers KV namespace at Cloudflare (the
free plan is enough) and an API token with the *Workers KV Storage: Edit* permission, then set
`STREAMER_ADMIN_KV_ACCOUNT_ID`, `STREAMER_ADMIN_KV_NAMESPACE_ID` and `STREAMER_ADMIN_KV_TOKEN`.
It holds the rooms' codes and names. The server reads it at the start and writes to it only when you
change something, so rooms do not depend on it: while it does not answer, everyone joins as before
and the server tries again. Only a deleted room can open again if the server restarts just then,
until the storage answers. Without a storage, deleted rooms open again after every restart.

### Updates without a break

If your service starts the new server before it stops the old one, set `STREAMER_HANDOFF_URL` to
`https://YOUR-SERVICE-ADDRESS`, and `STREAMER_TEMP_SECRET` as above. The old server then gives the
people in the rooms to the new one, and an update does not interrupt voice or streams. Without
this, everyone comes back by themselves after a few seconds.

A server that stops with no warning gives nobody away. With `STREAMER_TEMP_SECRET` set, those with
Backseat 0.6.1 or newer get their places back once it runs again (with the same
secret), and voice, streams and chat between them go on meanwhile.

### Several servers as one (optional)

Two or more of your servers can work as one: when one goes down, its rooms open on another by themselves.
Invites and codes stay as they are.
On each of them set:

| Variable | What it is |
|---|---|
| `STREAMER_GROUP` | all of the servers with their numbers, from 0 to 31, the same text everywhere: `0=https://a.example.com,1=https://b.example.com` |
| `STREAMER_NUMBER` | which of them this one is |
| `STREAMER_TEMP_SECRET` | the same on every server |

- **Give number 0 to the server you have now.** The rooms you already have live on it.
- **Each room has its own server**, so everyone in it meets there whichever server they come by. When it
  does not answer, the room goes to the next one, and comes back once its server has worked for 5 minutes.
- **Three servers are safer than two.** Of three or more, most have to agree that one is down. Of two each
  decides alone, so a room can split while they do not see each other. It comes together again after.
- **A room made on the [admin page](#the-admin-page-optional)** lives on the server whose page it is, or on a less busy one
  when that is full. Rooms the app makes by itself, where anyone may make them, all live on number 0.
- **The first time, Backseat asks** each person whether to go on at your other server: a server they do not
  know well may not send them just anywhere.
- **An invite opens while its server is down** only for those who were on that server before: a new person
  knows no other address yet.
- **A new server** needs its line in `STREAMER_GROUP` on itself; the others hear of it from it. Add it to
  their settings too, before any of them starts anew.
- **To move one room to another server**, press *Move* beside it on the [admin
  page](#the-admin-page-optional). Its invite and code stay the same and talks go on. Who was never asked
  about your other servers is asked now. If someone in it has 0.6.1 or older, it moves once they leave or
  update, and back to them when they come. Keep the server it was made on running: old invites lead to it, and it
  sends people on. Without a storage the move is forgotten when all servers start anew at once.
- **To take one out of use**, press *Take out of use* on the [admin page](#the-admin-page-optional) of any of them, or just stop it: it gives its rooms away first.
- **To remove one for good**, take it out of use, stop it, and take its line out of the settings of the others.
  Rooms made on it stop opening then, moved ones too; those of number 0 do not.
- Set everything else (who may make rooms, the relay, the storage) the same on all of them. They can share
  one storage: each writes its own key there.

This needs the version of Backseat after 0.6.1 or the web page. Older versions stay on the server they came by, and
the others come to them there. When that server is down they wait for it.

### A changed server

The invite pages link to the source code of the server, by default this repository. If you run a
changed server and its code is public, `STREAMER_SOURCE_URL` makes them link to the address where
it is.

### A relay for people who cannot connect directly (optional)

*Works with Backseat 0.6 and later.*

Some networks let no direct connection through. The server can then hand out logins to a TURN
server, which passes on the (encrypted) data of such a pair. While on it, the pair tries a direct
connection beside it now and then, and moves there once that one holds, with no break in the voice.
In the app such a friend has a server icon in voice. By default voice, chat and files up to 50 MB
go through it, streams do not.

It is off until you set `STREAMER_TURN` in the server's environment variables. Keep the keys and
the room codes there, never in a repository.

#### With Cloudflare

Cloudflare Realtime gives 1000 GB a month for free, then takes $0.05 per GB
([prices](https://developers.cloudflare.com/realtime/turn/faq/)). An hour of voice between two people is about 0.1 GB (our estimate).

1. In the [Cloudflare dashboard](https://dash.cloudflare.com) open *Realtime* and activate it. It
   asks for a card and for your consent to be charged for what is over the free traffic.
2. In *Realtime → TURN Server* create a key. Copy its ID and its token
   ([more](https://developers.cloudflare.com/realtime/turn/generate-credentials/)): the token is shown only once.
3. So that the server can stop before the free traffic ends, create an API token that only reads
   the statistics: *Account API tokens → Create Token → Custom token*, permission *Account →
   Account Analytics → Read* ([more](https://developers.cloudflare.com/analytics/graphql-api/getting-started/authentication/api-token-auth/)). Copy your
   [account ID](https://developers.cloudflare.com/fundamentals/account/find-account-and-zone-ids/) too.
4. Set the variables and start the server again. For one room (its code is the `XXXX-XXXX-XXXX`
   after `/j/` in its invite link; what follows the `#` is the room's secret and stays off the server):

   ```
   STREAMER_TURN=cloudflare
   STREAMER_TURN_KEY_ID=KEY-ID
   STREAMER_TURN_KEY_TOKEN=KEY-TOKEN
   STREAMER_TURN_ROOMS=XXXX-XXXX-XXXX
   STREAMER_TURN_BUDGET_GB=1000
   STREAMER_TURN_ACCOUNT_ID=ACCOUNT-ID
   STREAMER_TURN_ANALYTICS_TOKEN=STATISTICS-TOKEN
   ```

5. Look at the server's log: `the TURN key works` and `the traffic count works`. Otherwise it names
   the variables to check, never their values.

We found no way to make Cloudflare itself stop at 1000 GB. Without `STREAMER_TURN_BUDGET_GB` nothing
stops the relay, and Cloudflare charges for the rest.

#### With any other TURN server

Your own ([coturn](https://github.com/coturn/coturn), say) or a provider's, with one login:

```
STREAMER_TURN=fixed
STREAMER_TURN_URLS=turn:turn.example.com:3478?transport=udp,turn:turn.example.com:3478?transport=tcp
STREAMER_TURN_USERNAME=NAME
STREAMER_TURN_CREDENTIAL=PASSWORD
STREAMER_TURN_ROOMS=XXXX-XXXX-XXXX
```

Everyone in the rooms you allow gets this login as it is. Nothing counts its traffic, so the limits
below do not work with it: with `STREAMER_TURN_BUDGET_GB` set, the server takes the settings for a
mistake.

#### All the settings

A mistake in them turns the relay off and is named in the log; the rooms go on working.

| Variable | Meaning | Default |
|---|---|---|
| `STREAMER_TURN` | `cloudflare`, `fixed` (any TURN server with one login) or `off` | `off` |
| `STREAMER_TURN_KEY_ID`, `STREAMER_TURN_KEY_TOKEN` | Cloudflare: the TURN key | |
| `STREAMER_TURN_URLS`, `STREAMER_TURN_USERNAME`, `STREAMER_TURN_CREDENTIAL` | `fixed`: addresses like `turn:HOST:3478?transport=udp` (comma-separated) and the login | |
| `STREAMER_TURN_ROOMS` | which rooms may use it: their codes, comma-separated (dashes allowed), `signed` (rooms made with your secret), or `all` (every room on this server); `open` adds the [rooms anyone made](#rooms-anyone-can-make-optional) | no room |
| `STREAMER_TURN_ORDER` | `direct-first` (the relay only when nothing direct works) or `turn-first` | `direct-first` |
| `STREAMER_TURN_DIRECT_RETRY_MINUTES` | `direct-first`: how long a pair stays on the relay before it tries a direct connection beside it | `10` |
| `STREAMER_TURN_DIRECT_RETRY_MAX_MINUTES` | that wait grows up to this when the direct connection keeps breaking | `60` |
| `STREAMER_TURN_ALLOW` | what may go through: `chat`, `voice`, `stream`, or `none` | `chat,voice` |
| `STREAMER_TURN_FILE_MB` | the largest file, in MB; 0: no files | `50` |
| `STREAMER_TURN_LOGIN_HOURS` | how long a login lasts, 1-48 | `12` |

In a room that is not listed people connect directly, as without a relay. To put the relay first,
set `STREAMER_TURN_ORDER=turn-first`: then all that is allowed goes through it, and uses its traffic,
even where a direct connection would work. Such a pair does not look for a direct connection, so
nobody there can watch a stream unless `STREAMER_TURN_ALLOW` has `stream` too.

**Small streams, for phones and from browsers.** A stream uses far more traffic than voice: at 4000 kbit/s about 2 GB an
hour for each viewer. So `STREAMER_TURN_ALLOW` leaves streams out, but the server can let phones and
tablets have a small one, and a browser send one, from a phone's camera or a Mac's or Linux's screen (at
most 720p, to one person at a time). Between two Windows PCs no stream goes over the relay then:

| Variable | Meaning | Default |
|---|---|---|
| `STREAMER_TURN_PHONE_STREAM_KBIT` | the highest bitrate of such a stream, from 500 to 50000 (as much as the app can), for example `4000`; 0: no streams | `0` |
| `STREAMER_TURN_PHONE_STREAM_ROOMS` | in which rooms, written like `STREAMER_TURN_ROOMS`; they have to be among those too | all that may use the relay |
| `STREAMER_TURN_PHONE_STREAM_OFF_PCT` | from this part of the month's limit there are no more of them, and voice and chat keep the rest; 0: only the limits below | `70` |
| `STREAMER_TURN_PHONE_STREAM_IDLE_MINUTES` | after so many minutes without a touch the phone asks whether you still watch, and stops if nobody answers; 0: never | `60` |
| `STREAMER_TURN_PHONE_STREAM_HIDDEN_MINUTES` | it also stops after so many minutes with the screen locked or the app in the background; 0: never | `1` |

None of this touches a phone that is connected directly.

To let everyone stream over the relay, computers too and with no such rules, add `stream` to
`STREAMER_TURN_ALLOW` instead. With both set, only the bitrate and the last two rows hold for phones.

With Cloudflare the server can also watch the month's traffic:

| Variable | Meaning | Default |
|---|---|---|
| `STREAMER_TURN_BUDGET_GB` | the month's limit in GB; 0: none | `0` |
| `STREAMER_TURN_ACCOUNT_ID`, `STREAMER_TURN_ANALYTICS_TOKEN` | to read the used traffic: a token with the *Account Analytics* permission | |
| `STREAMER_TURN_METER_MINUTES` | how often it is read | `10` |
| `STREAMER_TURN_RESET_DAY` | the day of the month the count starts over (UTC), 1-28 | `1` |
| `STREAMER_TURN_WARN_PCT` | from here people are warned; 0: never | `80` |
| `STREAMER_TURN_LIMIT_PCT` | from here only the two below go through; 0: never | `90` |
| `STREAMER_TURN_LIMITED_ALLOW`, `STREAMER_TURN_LIMITED_FILE_MB` | like the two above | `chat,voice`, `0` |
| `STREAMER_TURN_OFF_PCT` | from here the relay is off until the count starts over; 0: never | `95` |

At `STREAMER_TURN_OFF_PCT` the server stops giving out logins and the apps leave the relay by
themselves; nothing has to be turned off at Cloudflare (the server also takes its logins back
there, but does not depend on it). Direct connections go on. Two people who cannot connect
directly then see that the relay's traffic is used up. To keep the relay on and pay for what is
over the limit, set `STREAMER_TURN_OFF_PCT=0` and `STREAMER_TURN_LIMIT_PCT=0`, or leave
`STREAMER_TURN_BUDGET_GB` out.

If Cloudflare does not answer with a count, the last one stands. After 24 hours without any the
rules of `STREAMER_TURN_LIMIT_PCT` apply (by default voice and chat, no files) until a count comes
again; the relay is not turned off for that. With `fixed` nothing counts the traffic: the relay
has no limit and is always on.

The apps keep to these rules; the server cannot see what goes through the relay. The count comes
from Cloudflare and may lag, which is why the relay goes off a little before 100.

### Phones and your server

A server built from this version supports [phones](#on-a-phone-or-tablet) with nothing to set.
An older one still lets a phone into rooms with a profile file. What the newer one adds:

- **Notifications from a phone's web app** (`POST /push`). A page may not ask the push services
  itself, so the server passes a member's encrypted notification on, to those of Google, Apple,
  Mozilla and Microsoft only. The PC app sends its own and needs no server for it.
- **"Add a phone" and one profile on two devices when only your rooms open.** With
  `STREAMER_OWNER_ROOMS=1` a server opens only the rooms in `STREAMER_ALLOWED_ROOMS` (codes,
  comma-separated) and those signed with `STREAMER_TEMP_SECRET`. The devices meet in small rooms
  of their own (`handover-...`, `devices-...`): the newer server lets in who already has the code
  of a room that opens there, and the phone that comes to them; an older one refuses. A stranger
  opens nothing by it. On a server that opens any room, these work on an older one too.
- **"Add a phone" over the relay.** The phone looks for a direct way to the PC and for one over the
  server's [relay](#a-relay-for-people-who-cannot-connect-directly-optional) at once, and the profile
  (sealed with the code's key) goes over the one that works. The relay is there if the PC has a room
  that may use it. The logins for that end after 10 minutes. The devices' room never uses the relay.

The page needs a server with HTTPS (`wss://`).

### On your own computer or server

With [Rust](https://rustup.rs) installed:

```sh
cargo run --release -p server -- 0.0.0.0:7800
```

The address is then `ws://YOUR-IP:7800/ws`. To reach it from the internet, open that port
on your router, or put it behind a reverse proxy with HTTPS and use `wss://`. Hosting
platforms that set `PORT` are supported as well (the server then listens on
`0.0.0.0:$PORT`).

What the server offers: `/ws` for the apps, `/live` as a health check, `/j/CODE` for
invite links that open the app (with a QR code for a phone when the server is behind HTTPS), and `/push` for notifications from the web app.

## Build from source

You need Rust (stable, MSVC), Visual Studio 2022 or its Build Tools with the C++
workload, GStreamer 1.28.10 (the official MSVC x86_64 installer from
<https://gstreamer.freedesktop.org/download/>, runtime and development files), NSIS 3, and
[Strawberry Perl](https://strawberryperl.com) and [NASM](https://www.nasm.us) for OpenSSL.

```powershell
$env:GSTREAMER_1_0_ROOT_MSVC_X86_64 = 'C:\path\to\gstreamer\1.0\msvc_x86_64\'
.\tools\bundle.ps1                     # dist\backseat: the app with the DLLs it needs
.\tools\installer.ps1                  # dist\backseat-setup-X.Y.Z.exe
```

`bundle.ps1` copies the GStreamer libraries and plugins the app uses, the Visual C++
runtime and the license texts, and fails if any DLL import does not resolve. The first
time it also builds OpenSSL from source (`tools\build-openssl.ps1`, about 10 minutes).
A build can have one server built in, with no server field in the app: pass
`-Server wss://HOST/ws` to `tools\installer.ps1`.

Releases are built by the `release` workflow in `.github/workflows` when a tag `vX.Y.Z`
is pushed, with the notes from `CHANGELOG.md`. Their checksums are signed (Ed25519), and the
app installs a stable update only with a valid signature; a fork needs a key of its own
(`tools\update-key.ps1`, then the secret `UPDATE_SIGNING_KEY`). The `mirror` workflow then
points the copy on SourceForge, which the app uses when GitHub fails, at the new release.

## License

Backseat is released under the [MIT License](LICENSE): use it, change it and share it, also for
money, as long as the license text stays with it. To send a change, see
[CONTRIBUTING.md](CONTRIBUTING.md).

The Windows build ships third-party libraries next to `backseat.exe`, most notably
GStreamer and GLib under the GNU LGPL 2.1 or later (unmodified, as separate DLLs that can
be replaced). See [THIRD-PARTY.md](THIRD-PARTY.md); the license texts are installed in
the `licenses` folder.
