# Changelog

Each `## X.Y.Z` section becomes the notes of the GitHub release for tag `vX.Y.Z`.

## Unreleased

- The local API says in words why a chat message did not go (it answered `NobodyOnline`), and [API.md](API.md) tells of `members[].idle` and lists `/game/share`.
- With several servers as one, the owner can move a single room to another server on the admin page. Its invite stays the same and talks go on.

## 0.6.2

Backseat no longer wakes your processor thousands of times a second.

- **Less work for the processor.** For every room you are in, also in the tray, Backseat looked a thousand times a second whether the server had sent something. Now it sleeps until something comes.
- **A still window sleeps.** The window was looked at on every refresh of your monitor, also minimized or in the tray. Now it is drawn when something in it changes. Push-to-talk without voice and the local API without calls sleep too.
- **Back to the MIT License.** Backseat is under MIT again instead of the GNU AGPL v3: use it, change it and share it as you like, only keep the license text with it.

## 0.6.1

Voice, streams and chat go on when the server goes down, and the server has far less to do.

- **A server that goes down no longer ends a talk.** Voice, streams and chat go straight between you, so they now go on for as long as you are connected with someone. Before, everything stopped after 15 seconds. Once the server is there again everyone gets their place back; until then you cannot be joined by anyone new. Who has 0.6.0 or older still drops out as before.
- *Reconnecting* no longer covers a stream that goes on, and says that it is the server that is missing.
- **Less traffic through the server.** All your rooms on a server share one connection, and what voice and streams measure all the time goes straight between you. In a talk of three the server carries 48 bytes a second for it instead of 220.
- The list of a room shows whose microphone or sound is off to everyone in it, not only to those in voice.

**On your phone and in the browser**

- Rooms open faster, and the page also goes on without the server.
- A button at the bottom shows who is in voice, before you join too, and whose microphone or sound is off.
- A room that has ended says so.

**For those who run a server**

- **Update it to get all of this.** Backseat 0.6.1 works with an older server as 0.6.0 does, with a connection for each room. For places to come back after it went down, `STREAMER_TEMP_SECRET` has to be set and stay the same.
- A page for the owner's rooms: make, name, delete and restore them at `/admin`. It is off until you set a password: see the [README](https://github.com/ArtemNA/backseat#the-admin-page-optional).
- The limit of 1000 counts connections, no longer the rooms on them.

## 0.6.0

Backseat on your phone and in the browser, a relay for friends who cannot connect directly, and a new look. All of it since 0.5.4; the sections of the betas in [CHANGELOG.md](https://github.com/ArtemNA/backseat/blob/main/CHANGELOG.md) have the details.

**Before you update**

- **Versions before 0.5 no longer connect with this one.** When a friend in your room still has one, a bar at the top says who. Friends on 0.5.4 and you go on as before. Only someone on 0.5.4 whom you meet for the first time waits for your *Trust*, and what they write does not reach your closed phone.
- Your rooms, chats, keys and settings stay as they are.
- When Backseat starts with Windows, it now opens its window. To keep it in the tray: *Settings → General*, under *Start Backseat with Windows*.
- *Leave room* is gone; *Go offline here* in the room's menu does the same. The server's address and the logs are in *Settings → For developers*, the logs with *Developer mode* on. *Trust* now holds back chat and files too, not only voice and the stream.
- A server of your own needs an update for the phone, the relay, *Invisible here* and the page an invite opens. Until then someone new who comes by that page's button waits for your *Trust*; with the link pasted in the app they come in at once.

**On your phone.** *Settings → Profile → Add a phone* shows a QR code: scan it with the [web page](https://artemna.github.io/backseat/) and the phone is you too, with your rooms and chats. It has voice, streams, chat with files, its own camera as a stream, and notifications while it is closed. They stay quiet while you use the computer. What you read on one device is read on the other.

**On a Mac or Linux, in the browser.** The same page has voice, chat, notifications and streams, and streams a screen, a window or a tab. A profile can be made on the spot.

**A relay for friends who cannot connect directly.** A server can offer one (TURN). Voice, chat and files up to a limit go over it, a direct way is looked for meanwhile, and the voice moves there without a break. Only where the server's owner set it up: see the README.

**A new look,** calmer, with one bar over a stream, a card for each person, and everything reachable from the keyboard. The window opens where you left it.

**In a room**

- **See what someone streams before you watch:** point at them, and a still picture of the stream comes up. Yours can be turned off in *Settings → Streaming*.
- **Invisible here,** in a room's menu: you stay connected, and the others do not see you in the list.
- How long everyone has been in voice, and how long a stream goes on.
- *My connection* and its advice go by the last 20 seconds and no longer blink.

**Chat**

- A draft for each chat, messages in the order you sent them, *Cancel* on a message nobody has yet, and GIFs that move.
- Pictures take far less memory, and downloads go on by themselves after a break.
- *Settings → Files → Never get pictures by themselves* is for everyone, on every server and in direct connections. A "never" for one server that you chose before stays, for that server, in the list below it.

**Protection**

- **An invite link carries a secret of the room** that the server does not get. Someone new who comes without it waits for your *Trust*. A room you already have gets it when its invite is first copied.
- **Compare the security code** with a person, to be sure that nobody is between you.
- Messages of people you do not trust are folded.

**Steadier.** Connections between two home routers, after a break, a restart or a server's update; streams on a loaded graphics card; and the end of a connection, which could rarely close the whole program. A crash always leaves a whole report.

**A new license.** Backseat is now under the GNU AGPL v3 instead of MIT: it stays free and open, and whoever shares a changed version or runs one for others gives them its code too.

**For those who have 0.6.0-beta.7**

- The phone stays quiet while you use the computer in any window, not only in Backseat's: a key, the mouse, a gamepad or your voice in the last 2 minutes. With the screen locked, notifications go to the phone as before.
- *My connection* counts a voice as late from 0.4 seconds instead of 0.3, and its last line no longer runs out of the menu in Ukrainian and Russian.
- The browser has Backseat in one tab at a time: two wrote over each other's chats and rooms. The second offers to go on there.
- On the phone and in the browser, voice moved from one room to another keeps its microphone. It was silent there.
- On the phone and in the browser, a stream watched for the second time that does not come is asked for again.
- An invite to a direct connection reaches a friend who is on the phone and at the PC at once. It could go to the phone only, which cannot take it.
- A stream that ended because the connection moved to a relay that takes none comes back by itself if a direct way is found within 20 minutes.
- After a long break of the server your devices find each other again without a restart of Backseat.

## 0.6.0-beta.7

**See what someone streams before you watch.** Point at a live streamer, beside *Watch*, and a small picture of their stream comes up. It is one still picture of just the screen or window they stream, taken only when somebody asks and at most every 30 seconds, and whoever looks at it is not counted as a viewer. None comes from an older version, from a browser, or while the streamed window is minimized, and the web page does not show them. If you do not want to show yours: *Settings → Streaming → Show a picture of my stream before it is watched*.

**A chat does not stay silent with someone whose connection was very quick.** On a busy computer the connection to a friend could be there before the chat was, and the two programs then never said to each other who they are: no messages went between them until the next connection.

**Files in the chat are told apart by whose they are.** Someone in the room could send a file under the same inner number as another person's file, and that one could then not be downloaded. The program and the web page now go by the owner too. Files and downloads you already have stay as they are.

**A stream started right after Backseat itself uses the best video format.** Pressed before Backseat had found out what the graphics card can encode, "Start streaming" went out in H.265 even where AV1 is possible. It now waits those moments, but not for good.

**A stream's picture is not started over while a busy graphics card makes room for it or draws it.** On a loaded computer that could take more than 2 seconds, and Backseat took its own video window for hung and opened it anew.

**A change of the stream's window or sound that failed can be made again.** After one that did not work out, the next change could say that all was well while viewers stayed without sound or picture.

**A microphone turned off while joining voice stays off.** Turned off (from a Stream Deck, for example) in the moment a voice chat was being joined, or joined again after a change of the microphone, it was shown as off to everybody and went on sending. With push-to-talk, or with the microphone already off, nothing is sent in the first moments of a voice chat either.

## 0.6.0-beta.6

**Backseat does not close by itself as a connection ends.** Three faults around the end of a connection between two people (a restart of the friend's app, a break, a message still on its way) could, rarely, end the whole program.

**A direct connection between two routers does not give up on a wrong way.** A stray packet from the same address, or a way that worked in one direction only, was taken for the connection, and then nothing more was tried. If nobody is heard within 10 seconds, the search for a way now goes on, for up to 5 minutes in all.

**A relay that does not work for the two of you no longer stands in the way of a friend on an older version.** After a break of more than about 40 seconds Backseat offers such a friend the server's relay. Where that did not open, it was offered again and again, and no direct way was tried in between. The two now take turns.

**A saved room opened under another name keeps its chat and voice.** Opened that way just as Backseat started, by an invite for example, the room could be joined a second time in the background, and the one you had open was left without chat and sound.

**A crash always leaves a whole report.** The file about a crash could, rarely, stay empty and the crashed program hang instead of closing. A process of its own writes that file now.

**Backseat finds its media parts at every start.** If Windows did not let it read its own plugin folder at the moment it started, it ran on without a way to connect to anyone until the next start. It now looks again.

**The delay in a voice member's menu does not turn into "?".** On a home network the way to the other person can be too short to measure, and the menu then lost the delay for some seconds.

**The local API comes back after a crash.** Started again right after one, Backseat could find the API's port still taken, and the API stayed off until the next start. It now tries again every 2 seconds.

**Someone's volume holds after their app restarts.** When a friend's app crashed or restarted while you were in voice, the volume you had set for them could come back only some 17 seconds later. It now does as soon as their name is known.

**An invite to a direct connection outlives a short break.** It went away after 15 seconds without the other person, while a broken connection can take up to 30 to be made again. It now waits 45.

**A stream from a browser goes on when your connection becomes direct.** With three people already watching directly, a viewer who moved from the server's relay to a direct connection lost the picture. They now keep it, as small as it was, until a direct place is free.

**Adding a phone goes on through an update of the server.** The phone could be left without the server's relay, and so without a connection where only the relay works. A server of your own needs this update for it.

**A message makes a sound on your own stream's page.** Messages are not shown there, and in the chat you had open they came in silence. The same on the other tabs of a narrow window, and in a private chat under a stream with the history closed.

**A damaged settings file is no longer passed over in silence.** If your rooms and settings cannot be read at the start, Backseat says so, and where it kept the damaged file.

**The offer of a longer delay goes by itself.** *The stream you watch stalls often* stood over the window until you answered it or closed the app. It now goes after a minute without a stall, and at once when you stop watching that stream or the streamer ends or restarts it. If a stream stalls often again, it comes back; closed with ✕, it stays away until the next start.

**Less work while a file is being sent.** The chat measured every message with a file several times a second during a transfer. It now does so only for one whose card changes.

**Sounds are turned off one kind at a time.** *Settings → Voice → Sounds* has a switch each for messages, voice, streams and push-to-talk. There was one for the first three, and its name did not say that it silences messages too. Who had it off still hears none of them. An invite to a direct connection from a private chat now keeps to the switch for messages; it always had a sound.

**Messages of people you do not trust are folded.** In a room's chat one grey line stands for them, *Message from …, whom you do not trust*, with *Show* and *Trust*. They are not counted as unread or found by search, and their pictures do not come by themselves.

- Nothing is lost: once you trust the person, their messages are in the chat like any other.
- A friend who came by the full invite link and wrote while you were away is folded until the two of you are in the room together, then all of it opens by itself.
- What was written before you came to the room is shown as before, and so is everyone new in a room without a secret in its invite.
- The phone and the browser do the same. Friends on older versions see their chat as before.

**A text sent right after a file stays under it.** Sent within the same millisecond, the two could stand in the wrong order.

**Invisible here.** A room's menu has *Invisible here*: you stay connected, chat and notifications go on, and the others do not see you in the room, nor your game or that you are away, and a message you got does not count for its *Delivered*. Your own name has a mark while it is so. It holds after a restart, and your other devices take it over as soon as they are online together. Update them all: one with an older version is still seen.

- In voice, streaming or watching a stream you are shown in that room, and hidden again ten seconds after it ends.
- What you write is seen as always, with your name. You do not come into the list by it.
- **Someone on 0.6.0-beta.5 or older** does not see you either, but the chat between the two of you waits while you are hidden, and catches up once you are shown, and you do not see whether they are in voice, away or in a game. The chat says whose waits.
- It hides you from people's lists, not from everyone: the room's server knows that you are there, and so do the members' apps, which only do not show you. Someone can also guess: a message to you goes while you are not shown online, and once you have it, its author can no longer take it back.
- A server of your own needs an update. On an older one everybody sees you, and the menu says so.
- The phone and the browser do the same: the room's menu, on a phone its list of people.

**One way out of a room.** *Leave room* is gone from a room's menu: it did the same as *Go offline here*, and its hint, that chat and notifications stay, was wrong. *Go offline here* now says that neither comes until you open the room. A direct connection still ends with its own button.

## 0.6.0-beta.5

**An invite link carries a secret of the room.** *Copy invite* now gives a link with a secret in it that is not sent to the server, and the QR code on the invite's page has it too. Whoever joins by such a link is let in at once, as before. Someone new who comes without it, by the bare code or an older link, is shown as such, and chat, files, voice and stream between the two of you wait for your *Trust*. People you already know in a room stay known, and rooms, links and friends on 0.5.4 go on working.

- A room you already have gets its secret when its invite is first copied, and whoever is known there by then gets it from you as you meet. For a room where every member came by a link with a secret, make a new one.
- You are asked for your *Trust* once for someone on 0.5.4 or 0.6.0-beta.4 whom you meet for the first time in a room with a secret.
- Came by the code and wait? Open the full link, and nobody who has the secret needs to press anything. It does not help once you have copied an invite of that room yourself: then ask for *Trust*.
- The phone and the browser do the same.
- A server of your own needs an update for the button and the QR code of the invite's page to pass the secret on; a link pasted in the app has it without one.

**Compare the security code.** *Security code* in a person's card shows 60 digits, the same on both sides. Read them to each other in a call or in person, press *They match*, and the person is marked as compared on this device. If the digits differ, someone may be between you.

**A draft for each chat.** A text you wrote and did not send stayed in the message box when you opened another chat, and *Enter* sent it there. Each room and each private chat now keeps its own text and attached files, and they are back when you open it again, until Backseat closes.

**Messages of a chat go in the order you sent them.** A text sent after a file in the same chat waits until the file is ready to go; other chats do not wait.

**Downloads in the chat no longer get stuck.**

- A download that was running or waiting for its owner goes on by itself after you join the room again, from where it stopped. It went back to *Download*.
- If the owner's file is moved, changed or cut while it is being sent, the download says so and can be tried again. It showed *Downloading* for good.
- *Download* pressed just as the file arrives no longer fetches it a second time.

**Catching up on a long chat takes less traffic.** When many missed messages were still on their way, they could be asked for again and come twice. Each now comes once.

**A volume and a mute are a person's, not a name's.** With two people of one name in voice, muting one muted both. Each now has their own, and keeps it under another name. What you have set by name stays until you change it.

**Set how loud someone is before they join voice.** The volume and the mute are on a person's card (right click on them) again also while they are not in voice, as in 0.5.4. They hold once you are in voice together.

**Link previews can be turned off.** *Settings → General → Previews of the links I send.* A preview is made on your PC, which asks the link's site for its title and picture as you send. On, as before, unless you turn it off.

**The window does not wait for the disk.** Reading and writing files now goes on beside the window. With the disk busy, changing settings held the window for about a tenth of a second at a time. And an error in one background task no longer closes the app: it is written to the log, and the rest goes on.

**The window's place, once more.** The window also opens maximized on the monitor it was dragged to, and a window moved right after the start is remembered.

**The picture of a stream is even again after its sound was turned off.** With the stream's sound kept out of your microphone, the picture kept no reserve against holds on the network until the stream was opened anew, also when the streamer had turned the sound off. And the first 3 seconds after a stream changed its codec no longer count into the delay shown.

**The delay shown in a voice member's menu is nearer to the real one.** It left out the time the sound waits at your speakers for a late piece and counted a device buffer larger than the real one, so it reads some tens of milliseconds more now. The delay itself is the same.

**A new try for a direct way between two routers starts with fresh addresses.** When a direct connection broke seconds after it was made, the next try could go to the friend's old address and lose 15 seconds.

## 0.6.0-beta.4

**How long in voice, how long live.** Beside everyone in voice you now see for how long they have been there, beside *Voice* for how long there has been someone at all, and under a stream for how long it goes on: in the Windows app, on the phone and in the browser. The time goes on over a lost connection, a restart or update of the app that brings the voice back, and a move from the PC to the phone; it starts again after leaving voice or ending the stream. For someone on an older version it shows only when they began while you were there. The server needs no update. The app's API has the times too.

**"Add a phone" also works where the phone finds no direct way to the PC.** After the QR code was read, the phone could stay on three dots for two minutes and then give up, even on the same Wi-Fi. It now looks for a direct way and for one over the server's relay at once and takes the one that works; the profile stays sealed with the code's key. It says what it is doing, and if neither works, says so after 45 seconds and what to try. The Windows app needs no update for it (from 0.6.0-beta.2 on); a server of your own does.

**Stream the phone's camera.** In a room on the phone press the camera at the top: look, choose the front or the back camera, the sound and the best quality, then *Go live*. Friends watch it as any stream, in the Windows app from 0.5.4 on and in the browser. Up to 3 people watch at once over direct connections, and one over the server's relay, where it allows streams for phones, in 720p at up to 4 Mbit/s. With the screen locked or the app in the background the stream is paused, and those who watch see that.

**Stream from a Mac or Linux.** In the browser, *Start streaming* over your name shows a screen, a window or a tab, up to 1080p at 60 fps and 20 Mbit/s. You see it before the others do, and can pick another while live. Its sound goes along where the browser gives it without the room's own voices in it: in Chrome that of a tab, and on a Mac of the whole system. Viewers and the relay as with the phone's camera.

**The interface on the official GPUI.** The Windows app now draws with GPUI as its authors publish it, and its switches, choices, buttons, fields and progress bars are the library's own instead of ours. They look a little different, and text on a button in the *Graphite* and *Mocha* themes is dark and easier to read. A chat with a hundred pictures takes about half the memory it took.

**The app from the keyboard.** *Tab* and *Shift+Tab* go through the rooms, the chats, the voice and stream controls, the menus, the settings and the player, *Enter* or *Space* presses, and a frame shows where you are.

- The player's bar can be dragged, and the arrow keys move it.
- A long line of code in a message scrolls sideways: by its bar, or with *Shift* and the wheel.
- Text selected over several screens of the chat is copied whole.

**The window opens where you left it.** The Windows app remembers its window's place, size, monitor and whether it was maximized. If that monitor is off or unplugged, the window opens in the middle of the main one, and goes back to its own monitor at a later start when that is on again, unless you moved the window meanwhile.

**A direct connection through a home router no longer stands still now and then.** After the way between two routers was found, voice and chat could still wait about 20 seconds and then go another way, when some other program on the PC used the same port number. More likely with many programs running.

**Coming back to a room, the connection comes back too.** Chat, voice and stream with a friend could stay away for 10 to 20 seconds when someone's connection to the server broke for a moment just as one of the two came back to the room, and with a friend on 0.6.0-beta.1 until one of the two joined again. It is now back within a few seconds, also with friends on 0.5.4 and 0.6.0-beta.1. (That a room taken off the list and added again had no connection at all was fixed in 0.6.0-beta.2.) Between some home routers it can still take up to half a minute.

**Messages of a room no longer wait as the app starts.** When someone was met right after the start, the room's messages could stand for up to half a second while the app loaded what a connection needs. It now loads that beforehand.

**Small fixes.**

- An invite to a direct connection goes away when the person it is with has left the room, instead of standing for two minutes. If the connection does not start on one side, the other is told at once, and why in your language and only once.
- The voice no longer gets lost when the microphone is changed twice in a row, or when you switch rooms in that moment.
- Messages that come while the chat is not on screen stay unread until you open it, and it opens at the first of them: under a stream with the chat history closed, in theater, on your own stream's page, and on the other tabs of a narrow window. In the browser on a computer, a page that you have not touched for two minutes no longer counts as in front of you: what comes stays unread, and your phone is told.
- With people in the room whose connection is still being made, the chat says so instead of *Nobody it is for is online*.
- A file with a very long name keeps its ending, so a picture still comes as a picture.
- Importing a profile made by a newer Backseat says that this one needs an update, and a history too big for a profile file is said at the export, not on the new PC.
- The rooms and settings are no longer lost when their file cannot be read at the start: one another program holds for a moment is read again, one that stays closed is left as it is, and a damaged one is kept aside as `state.json.damaged`, beside the app's other files.
- A message or a file that could not be sent comes back to the chat it was written in, also when another chat was opened meanwhile.
- A picture or a link's preview that cannot be unpacked no longer closes the app: only that picture is missing.
- The 30-second sound recording for a bug report no longer takes the hum of the mains for a crackle.

**A new license.** Backseat is now under the GNU AGPL v3 instead of MIT: it stays free and open, and whoever shares a changed version or runs one for others gives them its code too. Versions up to 0.6.0-beta.3 stay under MIT. The settings say so and link to the source code, in the Windows app and in the browser, and the invite pages of a server link to its code. The installer and the web page now also carry the license texts of every library in them.

**One viewer too many is told so.** A phone or a browser can stream to 3 people at once. In the Windows app the next one saw only *Connecting…* with no end; now it says that the stream has as many viewers as it can, and the picture comes by itself when someone leaves.

**A video format no longer goes missing after one failure.** When the graphics card's encoder failed once, for example because it was busy, its format was gone from the *Start streaming* window until Backseat was started again. It is now tried again when the window opens.

**Pictures in the chat take far less memory.** A photo was kept unpacked at its full size to be shown small. It is now made as small as it is shown, and pictures scrolled far away are let go and read again when you come back to them. Click one and it opens whole, as before.

**GIFs in the chat move.** They stood still at their first picture. They move while they are on screen and Backseat is the window you are in.

**Newer libraries.** GStreamer 1.28.10 instead of 1.28.9, with the fix of an error of its own: a connection closed in the middle of a transfer could leave a thread behind that used a whole processor core and more and more memory. OpenSSL, which encrypts the connections, is now 3.5.10 instead of 3.5.0, with the security fixes of the versions between.

**The app's file no longer names folders of the PC it was built on.**

## 0.6.0-beta.3

**A phone connects and shows a stream sooner.** Where only the server's relay gets through, the page now goes over it after 2 seconds instead of 8 and looks for a direct way beside it at once: the pair moves there when there is one. With a friend's app older than 0.6.0-beta.2 it takes as long as before. The sign over a stream that is starting leaves with the first picture, and a slow start is not begun again. A tap on the stream no longer presses what is behind it.

**Cancel a message nobody has yet.** Your own message that is not delivered has *Cancel* beside it, on the PC and on the phone. It goes from both of your devices and is never sent. Once someone has it, or a notification with it went to their phone, it can no longer be cancelled; if it turns out that they got it while you cancelled it, it comes back.

**Read on one device, read on the other.** What you read on the phone is no longer unread on the PC, and the other way round, in private chats and in rooms: at once when both are online, else as soon as they meet. What is unread now also stays unread after a restart of the app. For both of these your two devices need this version; your friends do not.

**One person with two devices is one in the list at once.** After an update or a restart, a friend with a PC and a phone was shown twice until both had connected directly, which a phone may never do. Each device now signs, through the server, which member it is, and an app that already knows the friend's key shows one row right away. The server sees no key, and the signature lets nobody in: chat, voice and streams wait for the connection's own proof as before. Someone whose key your app does not know yet is still two rows until the first connection. Both sides need this version; older ones ignore the signature and need no update of the server.

**Backseat on a Mac or Linux, in the browser.** The [web page](https://artemna.github.io/backseat/) now opens there at once and looks like the Windows app: voice, chat with files, watching streams and notifications, with a new profile made on the spot or the one from your PC. It can be installed as an app, but does not have to be. A profile made in a browser is only there, so the page offers to save its file.

**Invites for phones, Macs and Linux.** The page of an invite link now has a QR code with the same link: on a phone press *+*, *Scan a QR code*. Opened on Android, a Mac or Linux, the page's button brings the invite into the web app, also while you still make a profile there. On an iPhone, where no link can open an installed web app, the page says how to copy it over. The QR code and the button need the server's new version, behind HTTPS.

**A new profile on a phone.** Without Backseat on a PC, a phone can now start with a profile of its own. The QR code stays the first choice, and the app asks before it makes a second person of you.

- On a phone, the list of members shows one row for each person, and closing and opening the page quickly no longer lists you several times.
- On a phone, a swipe from the left edge does what the *back* button at the top left does, the same on an iPhone and on Android. The page goes with the finger, over the one it leads to. The main screens have no such button, and a swipe does nothing there.
- On an iPhone, letters no longer grow in parts of the page after the phone has been on its side.
- On a phone and in the browser, a stream's bitrate can be chosen apart from its size: 2 to 20 Mbit/s directly, never more than the streamer's own, and on a phone 2 or 4 Mbit/s through the relay, where the server allows it. Works with streamers on older versions.
- On a phone, the page that scans the QR code no longer jumps to its top, and *Cancel* is always in sight.
- On a phone, your PC is in your own row of that list (*You · in voice on your other device*), also while it is still being connected, and a friend who is in the room is no longer listed again under *Others who wrote here*. Works with friends and PCs on older versions.

In the Windows app:

- When a phone or a friend leaves the room, the app no longer shows the error "no peer … in this room".
- The tooltip of a button no longer stays over the video, or over full screen after a click on "Fullscreen (F11)".
- After the network held a stream back for about 0.6 s, the picture could stand for up to 0.68 s; now it is about half a second again.
- A room removed from the list no longer comes back when two are removed while one of them is connecting.
- After a start with the chat's files locked by another program, a room joined again keeps its chat and voice.
- "My connection" no longer shows "-0.0 Mbit/s".
- "Start streaming" now checks the video encoder again. If the chosen format no longer works (the graphics card or its driver changed), the stream starts in another one, and if none works, the app says so.
- "Showing 25 of 60 fps" over a stream now appears only when the window itself does not keep up, not when the network delivers the frames in bunches.
- A hidden spoiler in text you select in the chat is copied as "[spoiler]".
- The click that brings Backseat back in front from a game no longer closes the open settings or the "Start streaming" dialog.

## 0.6.0-beta.2

**Chat and files wait for your *Trust* too.** Someone who comes under a name you know, but with another security key, or whose name is not the one the room shows, now gets nothing from you until you press *Trust*: no room history, no new messages, no files. Before, only their voice and stream waited. Once you trust them (and they you, if they are asked too), both of you catch up on what was missed. Each person decides for their own app: the room's chat still passes through those in the room who trust them, or who have not updated.

**Nobody passes for someone you know.** A new message is taken only under the name its sender proved. One in the room's history whose name you know in that room with another security key, or that is your own, shows the start of its author's key next to the name (*Bob · 1a2b3c4d*). That can also be your friend from before a reinstall, so nothing is hidden.

**Backseat on a phone.** *Settings → Profile → Add a phone* shows a QR code: open the page it is for on a phone or a tablet, scan it, and the same profile is there, with your rooms and chats. The phone has voice, streams, chat with files, and notifications while it is closed. Voice and watching are on one of your devices at a time: the last one to start has it, the other leaves. Pictures download by themselves only from the people and in the rooms you allow there, as on the PC. A file your friend's one device does not have is asked of the other. On a server that opens only its owner's rooms, adding a phone needs the server of this version; an older one refuses, and the app says so.

**A viewer whose device shows no H.265 or AV1 gets another format it does show**, without a change for the others.

- When Backseat starts with Windows, it now opens its window instead of going straight to the tray. To keep it in the tray, turn off "Open the window at that start" in Settings, under "Start Backseat with Windows".
- For those who run a server: an update of it can keep everyone's voice and streams going (`STREAMER_HANDOFF_URL`, see the README).

**A way for friends who cannot connect directly.** A server can now offer a relay (TURN) for a pair with no direct connection: voice, chat and files up to a limit go through it, streams do not. The app says "over the server" beside such a friend, looks for a direct way again in the background, and moves back to it with no break in the voice. It works only on servers whose owner set it up (see the README), and both friends need this version for the way back.

- A friend connected over the relay has an icon of their own (a server), apart from the one for a hole punched in the NAT.
- When the relay takes no streams and nobody in the room is connected directly, "Start streaming" says so at once and works again by itself with the first direct connection. With someone connected directly the stream starts, and you see who will not get it; they see why instead of "Watch".
- After a quick restart of Backseat, voice with a friend could stay at "connecting" until you left voice and joined it again. It now comes back by itself, also with a friend on 0.6.0-beta.1. The friend's "away from the computer" mark, their game and "in another room" show again too. And someone who left no longer stays in the room for 20 seconds now and then.
- The server's owner can let phones, and only them, watch over the relay at a low bitrate (4000 kbit/s, for example), until a set part of the month's traffic is used. Between two computers no stream goes that way.
- When a connection through a hole punched in the NAT broke and the first new punch failed, Backseat went over the relay and did not answer the friend's next punch. It answers now, and with a friend on 0.6.0-beta.1 punches for up to 40 seconds before the relay. On the relay a direct way is tried after 3, 15, 30 and 60 seconds (between two PCs that punch) and then every ten minutes for as long as it lasts. Only a direct way that breaks within ten minutes again and again is tried less often, up to once an hour. The icon's tip promises that only where it happens.

- The local API (beta) sends a private message to someone who is away when their phone takes notifications from you, as the app's window does. Before, it refused.

## 0.6.0-beta.1

**Only 0.5 and later talk to each other now.** Versions before 0.5 no longer connect with this one: no chat, voice or stream with them. When a friend in your room still has one, a bar at the top says who, so you can ask them to update (in their app: Settings, Updates). Your own rooms, chat history, keys and settings stay as they are, whatever version you update from.

**A new look.** The app is calmer and closer to what you know from Discord.

- Menus and tooltips now open in windows of their own, so none of them hides under a video.
- One bar over a stream: quality and bitrate in one list, sound, stats on the picture, fullscreen, and the rest under "...".
- The sound and fullscreen buttons over the picture show only in fullscreen or a separate window, and only with the mouse near the bottom.
- A click on someone in voice, or a right click on anyone in the people list, opens their card; the room's name opens the room's menu.
- The first page asks one thing: do you have an invite, or do you want a room of your own.
- Settings have a list of sections on the left; "Start streaming" shows its quality in one line.
- The chat has dates between days and a small toolbar on a message. When the server does not answer, one plain card says so.

**Fixed**

- A connection with a friend that took long to open was sometimes closed right after it opened, or a later break of it went unnoticed.
- A stream could stop for everyone when a viewer left just as their quality changed.
- Turning the sound off just as someone joined voice did not always silence them.
- "Go offline" while the room was still opening brought it back; settings changed at the same moment as a room was left could be lost.
- After a failed update the bar kept saying "Downloading"; pressing the button twice no longer installs twice.
- A direct connection that failed to start no longer blocks the next one.
- A chat key file that cannot be read is never replaced by a new one; a damaged one is kept beside it.
- On a new installation with several rooms, one of them could be left without chat until a restart.
- When another program (an antivirus, say) held the chat's files as the app started, the room had no chat, voice or streams until a restart. Now it starts them once the files are free.

## 0.5.4

**Back together sooner after a break.** Some pairs of friends can only reach each other through a hole punched in both routers' protection. When the network between them lost packets for a few minutes, the app tried twice, then waited 3 minutes and meanwhile made only direct tries, which cannot work for such a pair. Now it keeps punching, with short pauses (10 seconds at first, a minute at most), joins in when the friend's app starts first, and does so even when only one side noticed the break. It works best when both have 0.5.4.

## 0.5.3

**Updates that get through.** When GitHub does not answer or its download stops, the app takes the update from a mirror on SourceForge. A slow connection no longer breaks the download after a minute.

**Signed updates.** A new version is installed only when it carries the project's signature, wherever it was downloaded from.

## 0.5.2

**Back where you were, by itself.**

- **The connection dropped** (up to 10 minutes): when it returns, you are back in the room, in voice, watching the same streams, and your own stream goes on.
- **The app crashed or was updated,** and runs again within 5 minutes: back in the room, in voice and watching. A microphone that was off stays off, and your own stream never starts by itself.
- **A streamer who dropped out** and streams again within 10 minutes is watched again.

Leaving the room or voice, stopping a stream or quitting the app is still final: nothing comes back after that. Works no matter which version your friends have.

## 0.5.1

**Away from the computer:** a yellow moon on someone's avatar, as in other chat apps. It shows after 10 minutes with no keyboard, mouse or gamepad input (30 while watching a stream), and at once when their screen is locked; hover to see for how long. Speaking in voice counts as being here. To see each other's moon, both need 0.5.1. Don't want to show it? Settings, General, "Show others when I am away". Only the time since the last input is read, never what was pressed.

## 0.5.0

Safer chat, files and connections, a player for received files, and steadier streams on a network that holds packets back. Works with friends still on 0.4 (with them everything goes as in 0.4; the new protection works between people who both have 0.5).

**Protection**

- **Chat and files are sealed with a post-quantum key exchange** (X25519 + ML-KEM-768) and signed keys (ML-DSA-65 beside Ed25519). Every connection checks the other side's certificate; between people on 0.5, voice and stream start only after the other side has proved who they are on that very connection, so a server in between gets nothing.
- **A name keeps its key in a room.** If someone shows up under a name already known there (or one that only looks the same) with another key, a red bar says so, and their voice and stream wait until you press **Trust**.
- **Files never come by themselves until you allow it:** pictures up to 5 MB from a person or in a room you allowed; "Never from …" beats any "Always". Settings, Files lists what you allowed. Downloaded files are marked as from the internet; names that could fool you are cleaned.

**Watching**

- **Streams freeze much less on a network that holds packets back now and then** (Wi-Fi, a busy upload). The reserve covers the longest hold seen (plus 40 ms) and refills by playing 5 % slower (not heard) instead of running dry; lost video is sent again over the connection with a friend (before, it broke until the next key frame); and a lost sound packet no longer holds back all the sound after it.
- **A longer delay mode** (up to 1 s) is offered after frequent freezes, in fullscreen too.
- **Stream volume up to 200 %.**
- **Chat only** tab while watching: the chat on the whole middle, the stream keeps playing behind a bar.
- The video window no longer shows as a second window on the taskbar.

**Also**

- **Direct connection from a person's menu** or their private chat, and the same person keeps the same private chat on every server.
- **Player** for sound and video files you received, with fullscreen.
- **Change your name** from the panel at the bottom. **Move your chat profile** to another PC (Settings, General, Profile).
- Updates still work when GitHub limits checks from your address (many people may share one): the app reads the releases feed instead.
- GStreamer 1.28.9.

## 0.5.0-beta.4

- **Stream sound no longer runs dry after a network hold.** When a sound packet was lost among those a hold let through at once, the pair's connection waited 150-190 ms for it and held all the sound behind it: the sound ran out and ~0.25-0.4 s were cut. It now goes on at once (the viewer needs this version).
- **Updates when GitHub refuses the check.** GitHub's API allows 60 checks an hour per address, which many people may share (403); the app then reads the releases feed instead.

## 0.5.0-beta.3

- **Lost video is sent again between two 0.5 apps.** Video packets lost on the way (a full router queue during a network hold) were never resent over the pair's connection: the picture broke until the next key frame. They are now resent, as on a stream's own connection. Both the streamer and the viewer need this version.

## 0.5.0-beta.2

- **Streams freeze less on a network that holds packets back now and then** (Wi-Fi, a busy upload). The sound's reserve was refilled only after it ran out, and each hold ate a little of it, so after a few holds of ~250 ms the stream froze although the reserve said 260 ms. It now covers the longest hold seen (plus 40 ms), and when holds have eaten into it, the sound plays 5 % slower (the pitch kept, not heard) until it is full again; the picture waits with it.

## 0.5.0-beta.1

A test build of 0.5. It talks to 0.4 too; the new protection works between people who both have 0.5.

- **Safer chat, files, voice and stream.** Chat and files are sealed with a post-quantum key exchange (X25519 + ML-KEM-768) and signed keys (ML-DSA-65 beside Ed25519). Each connection checks the other side's certificate; between people on 0.5, voice and stream start only after the other side has proved who they are on that very connection, so a server in between gets nothing.
- **A name keeps its key in a room.** If someone shows up under a name already known there (or one that only looks the same) with another key, a red bar says so, and their voice and stream wait until you press **Trust**.
- **Files never come by themselves until you allow it:** pictures up to 5 MB from a person or in a room you allowed; "Never from …" beats any "Always". Settings, Files lists what you allowed. Downloaded files are marked as from the internet; names that could fool you are cleaned.
- **Direct connection from a person's menu** or their private chat, and the same person keeps the same private chat on every server.
- **Player** for sound and video files you received, with fullscreen.
- **Chat only** tab while watching: the chat on the whole middle, the stream keeps playing behind a bar.
- **Stream volume up to 200 %.** A **longer delay** mode (up to 1 s) is offered after frequent freezes, in fullscreen too.
- **Change your name** from the panel at the bottom. **Move your chat profile** to another PC (Settings, General, Profile).
- The video window no longer shows as a second window on the taskbar.
- GStreamer 1.28.9.

## 0.4.1

A fix for voices that crackle on some PCs. Works with everyone on 0.4.0 and 0.3.

- **Voices no longer crackle on sound devices with an uneven buffer** (2 ms of silence every 10 ms, heard on some headsets after a while in voice, and gone only when someone rejoined). The sound device took a little more ahead than Backseat had ready; voices and sounds now play 30 ms later, which leaves it enough. In a test on such a device: the margin went from 10-30 ms to 50-60 ms.
- **"Compatible sound output" now really does something:** 60 ms more on top. Before, it asked for a bigger buffer, which the sound device ignored.
- **"Record 30 s for diagnosis" counts dropouts:** short runs of silence inside sound, which the old check missed when they came at no fixed place.
- The logs say once a minute how early sound reaches each output, by the device's own clock too, and how often it came late.

## 0.4.1-beta.1

A test build of 0.4.0 for voices that crackle on some PCs. Works with everyone on 0.4.0 and 0.3.

- **"Compatible sound output" now really does something:** it plays voices and sounds 60 ms later, so a piece that comes late still reaches the speakers in time. Before, it asked for a bigger buffer, which the sound device ignored.
- **"Record 30 s for diagnosis" counts dropouts:** short runs of silence inside sound, which the old check missed when they came at no fixed place.
- The logs say once a minute how early sound reaches each output, and how often it came late.

## 0.4.0

A new way to watch, one connection per friend, your game for others to see, and much smoother streams over Wi-Fi. Works with friends still on 0.3 (with them streams, voice and chat go as in 0.3, and they do not see what you play).

**Watching**

- **The stream comes first:** it fills the middle of the window, new chat messages float over the picture for 10 s, and the message box stays under it. "Chat history" opens the whole chat as a column on the right; the people list takes the same place, one at a time.
- **Theater (T in the video, or its button):** the stream on the whole window, with the message box and messages floating over the picture; move the mouse to see the other streams small.
- **Several streams at once** share the middle (side by side, one big, or a grid); a click on one makes it the main one, with its sound at full volume and the others quieter.
- **The settings, going live and the menus open over the stream** instead of hiding it.
- **Stream details (Shift+F3)** read plainly: the time from the streamer's screen to yours and where it goes, smoothness, losses, freezes, ping to the streamer and to the server.
- **Your own stream's preview** can be shown big while you stream; the side panel, the people column and the chat history can be resized at their edges.

**Smoother streams on a shaky network**

- **A watched stream no longer freezes and jumps when the streamer's Wi-Fi holds it back for a moment.** Frames are shown at the pace they were captured, and a reserve of up to 0.4 s (only on a network that keeps holding, back to 0.02 s after 2 quiet minutes) waits the holds out, picture and sound together. Only past that does the picture pause to catch up, for as long as it is behind, and then a fresh keyframe is asked for at once. In tests: 0.15-0.35 s holds no longer pause the picture (the longest gap between frames under 0.1 s), 0.6 s holds leave at most a 0.48 s gap (was 1.3-2.6 s).
- **A watched stream stays smoother on a busy PC:** the video window runs at a higher priority, as browsers and Discord do; voice and the stream's sound get Windows' "Pro Audio" priority.
- **The crackle in voice is fixed:** Backseat no longer asks sound devices for their shortest buffer, which on some of them left a short hole every 10 ms. For a device that still crackles there is "Compatible sound output (bigger buffer)" in the voice settings, and "Record 30 s for diagnosis" to send with the logs.
- **A muted stream comes back at once, in time**, and at the start of watching the sound catches up with the picture in about 2 s.

**One connection per friend**

- **Voice, streams, chat and files with a friend share one connection.** Joining voice or opening a stream starts at once, with no new connection or hole punched.
- **A friend behind a strict NAT connects in about 2 s on the first try**, and after a network drop everything comes back together within seconds: picture, voice, chat, and a file goes on from where it stopped.

**Your game**

- **Your game above your name, as in Discord.** Backseat finds the game you play (in a Steam, Epic, GOG, Xbox or other library, or a program you marked as a game) and shows it in your room. On by default in ordinary rooms and direct connections, off in temporary rooms; set per room in the "Shared" menu, or off everywhere with "Show what I play".
- **Stream your game with one click** with the button next to it, at the quality you used last. Games come first in the list of windows to stream.

**Chat**

- **Text can be selected and copied** (Ctrl+C), across messages too; a right click on a message copies it or its link, replies with the selection quoted, or opens a private message.
- **Files are less held back while you stream, watch or talk:** files up to 8 MB go at full speed; with no upload limit set, uploads go at 2 MB/s (1 MB/s while you stream).
- A picture in the chat shows alone, with its name, size and "show in folder" in its corner.

**Also**

- Nothing slow waits on the window any more: joining and leaving rooms, streams, voice and the chat run beside it, so it no longer freezes for a moment on them.
- The chat box takes typing again after a click on the video; errors and "reconnecting" float over the chat instead of moving the layout.
- Local API: the game in `/status` and for each member, the game as a stream's source, `POST /game/share` ([API.md](API.md)).

## 0.4.0-beta.8

A fix for 0.4.0-beta.7. Works with friends on 0.3 and earlier 0.4 betas; both sides on beta 8 get the whole fix.

- **A watched stream no longer freezes for 1-3 s when the streamer's network holds it back for half a second** (a Wi-Fi upload near the stream's rate did, every few minutes, while the sound played on). Backseat now leaves holds up to 0.4 s to the stream's reserve, which waits them out, and only past that pauses your picture to let the network catch up: for as long as you are behind (was twice that), and then asks the streamer for a fresh keyframe at once instead of waiting up to 2.3 s for the next planned one. In a test through a link barely faster than the stream: 0.35 s holds no longer pause the picture at all (the longest gap between frames 93 ms, was 1.6-2.6 s), 0.6 s holds leave at most a 0.48 s gap (was 1.3-2.3 s).
- Such a keyframe reaches everyone watching the same quality, as when someone starts watching; at most one every 3 s.

## 0.4.0-beta.7

A new look for watching, and fixes for 0.4.0-beta.6. Works with friends on 0.3 and earlier 0.4 betas.

- **Watching puts the stream first:** the stream fills the middle of the window, new chat messages float over the picture for 10 s, and the message box stays under it. "Chat history" opens the whole chat as a column on the right; the people list and the chat history take that place one at a time, and while you watch neither opens unless you open it (the one you left open last time stays open). The stream's bar (quality, sound, stats, pop out, full screen, stop) is now above the picture.
- **Several streams at once** share the middle (side by side, one big, or a grid); a click on one makes it the main one: its sound plays at full volume, the others' quieter.
- **Theater (T in the video, or its button)**: the main stream on the whole window, the others shown small for a few seconds when you move the mouse; it has the message box too, and messages float over the picture there as well. In a room, theater's box writes to the room's chat: a private chat open when theater comes on goes back to the room's, unless something is typed or attached there or files are being sent (one you open in theater stays). Its "Chat history" leaves theater with the history open.
- **The settings, going live and the menus (a voice member's volume and stats, a room's menu, the game's sharing) open over the stream** instead of hiding it. A menu closes when a dialog opens.
- **The chat box takes typing again after a click on the video** (the video kept the keyboard).
- **Stream details (Shift+F3)** read plainly: from the streamer's screen to yours, with the way, the reserve and the showing; smoothness, losses, freezes, ping to the streamer and to the server. The panel is see-through and rounded, and no longer cut at its bottom.
- **Your own stream's preview** can be shown big while you stream.
- **The side panel, the people column and the chat history can be resized** at their edges.
- **Nothing slow waits on the window any more:** joining and leaving rooms, starting and ending a stream, voice and the chat run beside the window, so it no longer freezes for a moment on them.
- The stream's latency figure is more accurate: its clock is synced over the direct connection to the streamer, not through the server.
- The picture and the sound stay in step when the reserve against network holds comes back down.
- A private chat with someone offline shows their name after a restart (it showed their key).
- A window restored from the taskbar on another monitor draws at its full size again (it drew only its old size).
- Fewer log lines (microphone levels every 10 s, repeated warnings counted).

## 0.4.0-beta.6

Fixes for 0.4.0-beta.5. Works with friends on 0.3 and earlier 0.4 betas.

- **A watched stream no longer freezes and jumps when the streamer's network holds it back for a moment** (Wi-Fi often does, for 0.1-0.3 s). Frames are now shown at the pace they were captured, not as they arrive, so a hold shorter than the reserve is not seen at all. In a test with 150 ms and 300 ms holds: no pause over 18-26 ms between frames, where beta 5 stood still 152 and 306 ms at each.
- **The reserve against such holds goes up to 0.4 s** (was 0.2 s). It grows only on a network that keeps holding the stream back and comes back down to 0.02 s once the holds stop for 2 minutes. The picture and the sound wait together and stay in sync.
- **A stream that shares no sound is protected too:** the picture keeps its own reserve, learnt from the holds its frames show, by the same rule.
- **Possible fix for a crackle in what you send:** the microphone and the sound captured for your stream no longer ask the device for its shortest buffer either (as the speakers since beta 5); at most about 8 ms more delay.
- **"latency" in the stream's details (Shift+F3) is now from the streamer's capture to your screen**, including that reserve. "ping" is now called "server ping": it is the time to the server, not to the streamer.
- **A muted stream comes back at once, in time.** While muted, its sound was mostly thrown away on the way, and after unmuting it came about 60 ms late for a few seconds.
- **At the start of watching, the sound catches up with the picture in about 2 s**, not 10-16 s.

## 0.4.0-beta.5

Fixes for 0.4.0-beta.4. Works with friends on 0.3 and earlier 0.4 betas.

- **A friend behind a strict NAT connects in about 2 s on the first try**, not after 20 s. The first connection of the session now learns both NAT kinds at once and, only when one side needs a hole punched, punches it next to the direct try. Friends who connect directly are not touched.
- **Possible fix for a crackle in voice** heard by some friends: Backseat no longer asks the sound card for its shortest buffer (the "low latency" mode). On some devices (seen with a 96 kHz, 8-channel virtual device with a 2 ms period) that left a short hole every 10 ms. Not yet confirmed on the PC where it happened.
- **"Compatible sound output (bigger buffer)"** in the voice settings: a longer buffer (100 ms instead of 40) for devices that still crackle; voices come about 50 ms later; takes effect after a restart.
- **"Record 30 s for diagnosis"** in the voice settings: 30 s of Backseat's own mix, what Backseat hands to Windows and what the output device plays in all (other programs too), with a check of each for the crackle, kept next to the logs for a day and sent with them. Only the last recording is kept.
- **Files are less held back while streaming, watching or in voice:** files up to 8 MB go at full speed (within 8 MB per 10 s in all); with no upload limit set, uploads go at 2 MB/s (1 MB/s while you stream) instead of 512 KB/s.
- **A watched stream stays smoother on a busy PC:** the video window runs at a higher priority, as browsers and Discord do for their video. In a test with the CPU busy, the worst second went from 46–52 to 56 fps.
- "Show in folder" for a downloaded file selects it in its folder again (it opened Documents).

## 0.4.0-beta.4

Fixes for 0.4.0-beta.3. Works with friends on 0.3 and earlier 0.4 betas.

- **After a network drop, a friend behind a strict NAT is back in seconds**, not about a minute. A connection that needed a hole punched through the NAT now punches a new one at once when it breaks, instead of first trying for 20 s a direct connection that cannot work.
- **Voice and the stream's sound get priority on a busy PC** (Windows' "Pro Audio" class, as other voice apps use). In a test with the receiving PC's cores busy, voice lost under 0.1 s of sound a minute instead of about 1 s.
- **Chat:** the selection follows the mouse at once; a right click on a message copies it or its link, replies with the selection quoted, or opens a private message; lines of code blocks can be selected; a shaky click on a link opens it.
- **An error or "reconnecting" floats over the chat** instead of a line that pushed the videos and the chat down and back.
- **The stream studio in a narrow window** wraps its tiles instead of cutting them off.
- The log says more to find sound and picture problems: once a minute while in voice or a stream, how busy the PC and Backseat are, how much speech the microphone's processing took out, and why frames of a watched stream were not shown.

## 0.4.0-beta.3

Fixes for 0.4.0-beta.2. Works with friends on 0.3 and earlier 0.4 betas.

- **Backseat no longer hangs while the local API is on** (for example with the Stream Deck plugin). Looking up the game you play from the API and from the window at the same time could stop the window for good.
- **The "fewer frames shown" warning is drawn over the video**, under its badge, instead of a line above the videos that came and went and moved the whole layout. It comes and goes only after 3 s, so the first second of watching no longer blinks it.
- **Chat text can be selected with the mouse and copied with Ctrl+C**, across several messages too. Links and spoilers still open with a click.
- **"Show what I play" in the settings** (on by default) turns the game status off for every room and direct connection at once.
- **"This is a game" button** for a window over the whole monitor that only looks like a game: it is never shown to others until you mark its program as a game ("Go live" no longer shows it ticked).
- **The game shown is the one on screen**, before a minimized one.
- **A picture's corner menu in the chat sits on the picture**, not over the empty band beside a wide one.
- Watching over the one connection: after the connection is made anew, the picture recovers from a loss at once again (it waited for the next planned key frame).

## 0.4.0-beta.2

The game you play, shown to your friends, and streamed with one click. Works with friends on 0.3 and 0.4.0-beta.1 (they do not see what you play).

- **Your game above your name, as in Discord.** Backseat finds the game you play (one in a Steam, Epic, GOG, Xbox or other game library, or a program you marked as a game) and shows it to the others in your room: "Playing Elden Ring". The name is the game's folder in its library, never a window's title. On by default in ordinary rooms and direct connections, off in temporary rooms; the "Shared" menu under it turns it on or off per room.
- **Stream your game with one click.** The button next to it starts streaming the game at once, with the quality you used last. "Go live" still opens on your last choice.
- **Games come first in the list of windows** to stream, marked as games. A window over the whole monitor may count as a game there, but is never shown to others.
- **The window tab of "Go live" shows its pictures at once** (they came up to 2 s later).
- **A picture in the chat shows alone**, without the file card under it; its name, size and "show in folder" are in its corner when the mouse is over it.
- Local API: the game in `/status` and for each member, `{"kind": "game"}` as a stream's source (a Stream Deck key can stream the game you play), `POST /game/share`. See [API.md](API.md).

## 0.4.0-beta.1

One connection per friend. Works with friends still on 0.3 (with them everything goes as before).

- **Voice, streams, chat and files with a friend share one connection** instead of one each. Joining voice or opening a stream needs no new connection and no new hole punched through the NAT, so they start at once once you are in a room together.
- **After a network drop everything comes back together**, within a few seconds of the network: the picture, voice and the chat. A file being sent goes on from where it stopped.
- **Voice joins at once over a connection that is already up**; if it is not up within 5 s, voice takes a connection of its own as before and moves over later.
- **A connection that stops carrying sound or picture while the chat still goes is made anew** (about 4 s without sound or picture).
- Friends on 0.3 are connected as in 0.3: their voice and streams on connections of their own.
- Fixed: a connection could stay down for good after a drop while a file was going (also in 0.3).
- Known in this beta: a stream watched over a connection that never comes back after a drop may show "connecting" until you open it again.

## 0.3.2

- **A screenshot pasted into the chat goes once.** Some screenshot tools put the shot on the clipboard both as a file and as a picture, and the chat sent both, the same picture twice under two names.

## 0.3.1

Less sound and picture lost on a network that drops packets. Works with friends still on 0.3.0 (they get it as before).

- **A stream's sound and voice carry a copy of the packet before in each**, so one lost packet is rebuilt from the next with no extra wait. In our test with 10% of packets lost, 1% of the sound was lost instead of 10%. The cost: the stream's sound about twice its 128 kbit/s, voice about twice too (a few dozen kbit/s).
- **The picture sends 10% more packets that rebuild lost ones** when a resend would come too late (a far or slow link). In our test with 5% loss and 80 ms one way: 25 frames a second instead of 14.
- **The chat stays at its end while a link's preview or a picture loads**, until you scroll up (it opened a little short of the end).
- The log shows how many video packets were rebuilt.

## 0.3.0

Chat, and a new window. Both sides need this version to chat.

- **Chat in every room**, peer to peer like the streams: no server keeps your messages. Formatting (bold, italic, struck, spoilers, quotes), code blocks with a copy button, link previews (YouTube and others), files and pictures (drop, paste or attach; big files are fetched on a click, pictures come by themselves). History is kept 30 days on each computer, signed by its author.
- **Private chats**, as in Discord: Home at the top of the left rail lists them, from every room, with what is unread. A click on a person opens one.
- **Search** over messages and files' names: words, `from:name`, files, pictures, links, code, the last day or week, this chat or all.
- **A new window**: the room's channels on the left (its chat, who is live, voice), the streams you watch over the chat (drag the edge, or fold them into a line), the people on the right. Under 1100 px the people column opens on demand; under 760 px the window turns into tabs (chat with a small player, streams, people) with the rooms in a menu.
- **The chat opens where you stopped reading**, with a "new" line, as in Discord.
- **Where you are live, in voice or watching** shows on the rooms in the rail, and on Home.
- **Themes**: Dusk (the new default), Slate, Graphite, Mocha and the old look; Settings, General, Theme.
- **A sound and a flashing taskbar button** for a new message when the app is not in front; a room's message has a sound of its own, different from a private one.
- **Files wait to be sent**: pasted (Ctrl+V), dropped or picked, they show over the box and go with your message when you press Enter; more than ten go as several messages. A file in your own message shows its progress.
- **Files are held back while you stream, watch or talk**, so they do not crowd out the stream on the same path (512 KB/s when your upload limit is not set); a button sends one at full speed.
- **A picture opens big** on a click, over the window (a click or Esc closes it).
- **A stream's sound keeps a reserve for a network that holds packets**, as voice does: it grows to the holds seen lately (up to 0.2 s) and comes back down when they stop. The picture waits as long, so sound and picture stay together. A hold longer than the reserve is one gap, and what piled up behind it is skipped.
- **A quality change no longer freezes the stream** for everyone now and then.
- **A voice member's menu** shows the delay in a box of its own (mouth to ear, then its parts) and has "Message privately". A private chat's "online in <room>" opens that room.
- **Developer mode** (Settings, General): the logs' folder, the remote control tab, the server field, and sending your logs and crash records to someone privately (with a warning: they hold personal things).
- **The file picker** opens in Downloads, and one that Windows fails to show is closed after 8 s, so the app no longer stays locked behind it.
- **Safer files from others:** only a file named as a picture comes by itself (a file merely said to be a picture waits for a click), a broken file id from another member no longer takes the app down, and an empty file finishes.
- Fewer hole punches for chat: at most one a minute, and a link that cannot open tries again later and later (up to 5 minutes). A chat link whose channel closed is made anew.
- Rooms' two letters on the rail come from the words in the name.
- The settings' lists follow a language change at once; scrollbars show all the time again.
- **The local API has the chat** (beta): chats, messages, sending, search (API.md).

## 0.3.0-beta.2

- **A stream's sound keeps a reserve for a network that holds packets**, as voice does: it grows to the holds seen lately (up to 0.2 s) and comes back down when they stop. The picture waits as long, so sound and picture stay together. In our test with a hold of 0.15 s every 9 s, the sound ran out 0 times after the first two holds (3 times before). The sound then comes at most about 0.26 s late; a hold longer than the reserve is one gap, and what piled up behind it is skipped.
- **A quality change no longer freezes the stream** for everyone now and then.
- **Fewer hole punches for chat**: at most one a minute, and a chat link that cannot open tries again later and later (up to 5 minutes), instead of every 20 s once per shared room. Punching is heavy for routers on the way.
- **Files are held back while you watch too**, not only while you stream or talk, and to 512 KB/s when your upload limit is not set: they no longer crowd out the stream on the same path.
- A message in a room's chat has a sound of its own (different from a private one), and it now plays when another program is in front.
- The "full speed" button leaves once a file is sent; the sender sees the progress.
- A file in your own message is no longer squeezed to a letter's width; its buttons are on a line of their own.
- The bar under the player stays on one line (the stats button is an icon).
- The chat is lighter: a file's progress no longer rereads the whole chat, messages are not parsed again at every redraw, and pictures leave memory when you open another chat.

## 0.3.0-beta.1

Chat, and a new window. Both sides need this version to chat.

- **Chat in every room**, peer to peer like the streams: no server keeps your messages. Formatting (bold, italic, struck, spoilers, quotes), code blocks with a copy button, link previews (YouTube and others), files and pictures (drop, paste or attach; big files are fetched on a click, pictures come by themselves). History is kept 30 days on each computer, signed by its author.
- **Private chats**, as in Discord: Home at the top of the left rail lists them, from every room, with what is unread. A click on a person opens one.
- **Search** over messages and files' names: words, `from:name`, files, pictures, links, code, the last day or week, this chat or all.
- **A new window**: the room's channels on the left (its chat, who is live, voice), the streams you watch over the chat (drag the edge, or fold them into a line), the people on the right. Under 1100 px the people column opens on demand; under 760 px the window turns into tabs (chat with a small player, streams, people) with the rooms in a menu.
- **The chat opens where you stopped reading**, with a "new" line, as in Discord.
- **Where you are live, in voice or watching** shows on the rooms in the rail, and on Home.
- **Your stream's buttons** (change, stop) are at the bottom left, where you start it.
- **Themes**: Dusk (the new default), Slate, Graphite, Mocha and the old look; Settings, General, Theme.
- **A sound and a flashing taskbar button** for a new message when the app is not in front.
- **Files wait to be sent**: pasted (Ctrl+V), dropped or picked, they show over the box and go with your message when you press Enter; each can be taken off.
- **A picture opens big** on a click, over the window (a click or Esc closes it).
- **A voice member's menu** shows the delay in a box of its own (mouth to ear, then its parts) and has "Message privately". A private chat's "online in <room>" opens that room.
- **Developer mode** (Settings, General): the logs' folder, the remote control tab, the server field, and sending your logs and crash records to someone privately (with a warning: they hold personal things).
- **The file picker** opens in Downloads, and one that Windows fails to show is closed after 8 s, so the app no longer stays locked behind it.
- Rooms' two letters on the rail come from the words in the name ("(Не)Геи" is "НГ").
- The settings' lists follow a language change at once.
- **The local API has the chat** (beta): chats, messages, sending, search (API.md).
- Scrollbars show all the time again (they showed only under the pointer).

## 0.2.29

- **A stream's sound no longer wheezes when the network holds packets.** On Wi-Fi, packets sometimes come in a burst after a pause of 0.1-0.3 s; the sound then broke up into bits for a moment. Now such a pause is one short gap and the sound goes on clean (in our test: 1-8 breaks per hold before, none now).
- **The stream's sound delay does not grow.** When the sender's clock runs a little fast, the extra is played a few percent faster (the pitch stays the same) instead of piling up or being cut out. The cost: on a clean connection the stream's sound comes about 25 ms later than before.
- **Voice no longer drops out when the other side's network holds packets.** Backseat keeps a small reserve of each voice that grows to the holds it has seen lately (up to 0.3 s), so the next hold plays from it. When the holds stop, the reserve shrinks back within about 2 minutes. The cost: while a friend's network keeps holding packets, their voice reaches you up to 0.2 s later.
- **Wi-Fi asks Windows for low latency** (media streaming mode: fewer background scans) while you stream, watch or talk in voice, and goes back when you stop.
- **A short hold on the way no longer pauses the video** when the delay is already falling by itself.
- **More in the log for sound that hiccups:** holds on the way, the speakers' format, output breaks, how much of each voice went missing, the network adapter and Wi-Fi link.

## 0.2.29-beta.2

- **Voice no longer drops out when the other side's network holds packets.** On Wi-Fi, a friend's voice sometimes stops for 0.1-0.4 s and then comes all at once. Backseat now keeps a small reserve of their voice that grows to the holds it has seen lately (up to 0.3 s), so the next hold plays from it instead of dropping out. In our test, after the first few holds no sound went missing (before: 0.3 s missing each round). When the holds stop, the reserve shrinks back within about 2 minutes, in the pauses of speech.
- The cost: while a friend's network keeps holding packets, their voice reaches you up to 0.2 s later.
- The log says once a minute how much of each voice went missing and how big the reserve is.

## 0.2.29-beta.1

- **A stream's sound no longer wheezes when the network holds packets.** On Wi-Fi, packets sometimes come in a burst after a pause of 0.1-0.3 s. The sound then broke up into bits for a moment (half of each syllable, then silence). Now the pause is one short gap and the sound goes on clean. In our test, a hold of 84-308 ms gave 1-8 breaks before; now it gives none.
- **The stream's sound delay does not grow.** When the sender's clock runs a little fast, the extra is played out a few percent faster (the pitch stays the same) instead of piling up or being cut out. Only after a long drop (over 0.6 s behind) is the rest cut in one go. The cost: on a clean connection the stream's sound comes about 25 ms later than before.
- **Wi-Fi asks Windows for low latency.** While you stream, watch or talk in voice, Backseat turns on Windows' media streaming mode on a connected Wi-Fi adapter: fewer background scans that hold packets for a moment. It goes off when you stop. It is not tested on Wi-Fi yet; the log says whether Windows took it.
- **A short hold on the way no longer pauses the video.** When the delay is already falling by itself, the stream does not stop to catch up, so the picture does not freeze longer than the hold itself.
- **More in the log for sound that hiccups.** Each hold on the way, the speakers' format, sound output breaks a minute, the network adapter and Wi-Fi link, and every program's sound sessions.

## 0.2.28

- **Switching rooms is instant.** Every room in your list stays connected in the background, not only the one you watch, stream or talk in, so opening another room and coming back no longer joins again: the people, the streams and the stats are there at once. Before, going back to a room you only looked at took a few seconds, and the window showed the old room meanwhile.
- **"In another room".** In a room you have not opened (and are not in voice, live or watching there), the others see you dimmed at the end of the list, with *In another room* under your name. Both of you need this version for it. A room you leave with *Leave* stays offline, also after a restart, until you open it again.
- **A room no longer shows twice on the left.** Sometimes a room was saved a second time with no server, and clicking that copy said the server address was empty. The copy goes by itself when you update.
- The readme says plainly that a strict NAT (symmetric NAT, CGNAT) works when one of you is behind it, and that with both behind one it may not connect (not tested).

## 0.2.27

- **Connecting where it never worked: through a hole punched in the NAT.** When two people cannot connect directly (one behind a provider's shared address, CGNAT, the other behind an ordinary home router), Backseat punches a hole through the NAT by itself and connects voice and streams through it, with no relay server in between: the sound and video still go straight from one computer to the other. Both sides find out their kind of NAT in about a second, so with such a pair the hole is punched at once: voice connects in a few seconds, a stream starts in a few seconds. Behind other NATs nothing changes.
- **A direct connection (no server) punches too.** The invite and the answer carry each side's kind of NAT, and each side punches from the moment it pastes the other's text, waiting up to 5 minutes for the other. If the usual connection does not come up, its own messages go through the hole as well, signed with a key made from both texts, so nobody who has not seen your texts can add or change them. Both of you need this version for it.
- **Voice in a direct connection.** *Join voice* is in the side panel there too, with the same controls as in a room: mute, deafen, each person's volume, *Mute for me* and the delay. Both of you need this version for it.
- **You see how each connection stands.** By a person in voice, on a stream's tile and in your viewers list: a quiet spinner while connecting, a yellow lightning bolt while punching, a small grey link while the connection goes through a punched hole. Hover them for a word on what they mean.
- **Mute a person for yourself.** Click someone in voice: *Mute for me* turns their sound off for you only; their volume stays as you set it, and Backseat remembers it by their name. A crossed speaker shows by their name.
- **The delay to each person in voice.** The same menu shows about how long their voice takes to reach your ears, and its parts: their side (microphone, noise suppression, encoder), the network, what waits on your side, and your output. With someone on an older version their side is not known, and the menu says "at least".
- **Voice delay no longer grows in long sessions.** Sound that comes faster than it is played (two clocks that differ a little) is trimmed in pauses down to a small cushion, so a voice is not seconds late after an hour.
- **The connection to the server no longer breaks every few minutes.** It dropped with "The specified data could not be decrypted" every 10-40 minutes (it came back within two seconds, so mostly you did not notice).
- **The video window.** The mouse wheel no longer changes the volume. In full screen it zooms, now from the stream's full picture with a sharper filter, and you can drag the zoomed picture with the left button.
- **Beta versions, if you want them.** *Settings → Updates → Get beta versions*. Off (the default) you get stable versions only; turning it off later does not go back by itself, you update when a stable version newer than yours comes out.
- **Crash records.** If Backseat closes by itself, the log says where, and a dump goes to `%LOCALAPPDATA%\Backseat\crashes` (the last 3 are kept). The dump holds the app's memory, so send it only to someone you trust.
- **Measurements for sound that hiccups.** Once a minute the log says how late packets came for each voice and stream, how long your own sound took inside Backseat before leaving your computer, and, while you stream, each viewer's round trip and your upload. Send your log (and your friend's) after a session where the sound hiccuped.

## 0.2.27-beta.5

- **Mute a person for yourself.** Right-click (or click) someone in voice: *Mute for me* turns their sound off for you only; their volume stays as you set it, and Backseat remembers it by their name. A crossed speaker shows by their name.
- **The delay to each person in voice.** The same menu shows about how long their voice takes to reach your ears, and its parts: their side (microphone, noise suppression and encoder, which their Backseat tells yours), the network, what waits on your side, and your output. With someone on an older version their side is not known, and the menu says "at least".
- **The video window.** The mouse wheel no longer changes the volume. In full screen it zooms, now from the stream's full picture with a sharper filter (a stream larger than your screen looks crisper zoomed in), and you can drag the zoomed picture with the left button.
- When a NAT hole is punched for a direct connection while the other side is late, Backseat sends fewer probes (20 a second instead of 50), so a cheap router has less to keep track of; a side that pastes its text late may wait a few seconds longer.
- The log says, for each voice, how late its packets were at the network socket and how long ours took to reach it, to tell whose side delays a voice.

## 0.2.27-beta.4

- **The connection to the server no longer breaks every few minutes.** It dropped with "The specified data could not be decrypted" every 10-40 minutes, now and then every few (it came back within two seconds, so mostly you did not notice). Backseat read from it with a 1 ms timeout, which Windows does not handle well; it now reads without one.
- When both sides are on one network, punching through the NAT can no longer connect a side to itself.

## 0.2.27-beta.3

- **A direct connection (no server) also punches through the NAT.** The invite and the answer now carry each side's NAT kind; when one side is behind a provider's shared address (CGNAT) and the other behind an ordinary router, Backseat punches a hole from the moment each of you pastes the other's text, waiting up to 5 minutes for the other side. If the usual connection does not come up, the connection's own messages go through that hole too, signed with a key made from both texts, so nobody who has not seen your texts can add or change them. Both of you need this version for it; with an older one a direct connection works as before.
- **Crash records.** If Backseat closes by itself, the log now says where (the error, the module and the thread), and a dump (one to a few MB) goes to `%LOCALAPPDATA%\Backseat\crashes` (the last 3 are kept). The dump holds the app's memory, so send it only to someone you trust.
- **Measurements for short sound drops.** Once a minute the log says how late packets came for each voice and for a stream's sound and video, counted from when the other side recorded them (a router's queue behind a small upload shows as packets late by tens to hundreds of ms, none lost); how long your own voice and stream sound took inside Backseat before leaving your computer (a computer busy with a game shows there); and, while you stream, each viewer's round trip and your stream's upload. Send your log (and your friend's) after a session where the sound hiccuped.
- The tip of the connection icon by a person in voice no longer hides under the video.

## 0.2.27-beta.2

- **Connecting through a punched hole is much faster.** At the start of each connection both sides find out what kind of NAT they are behind (about a second); when one keeps its ports and the other changes them (a provider's shared address), the hole is punched at once instead of after the direct try gives up. Voice with such a friend now connects in a few seconds instead of about 12; a stream starts in a few seconds instead of about 25. Behind other NATs nothing changes: the direct try goes first, as before, and if a NAT becomes easier later, the direct way is used again.
- If punching at once does not work, the punch after the direct try still comes, as in beta 1.
- While a hole is being punched, your viewers list shows it, not "failed".

## 0.2.27-beta.1

A beta: new things for those who want them sooner. It may have bugs.

- **Voice and streams through a hole punched in the NAT.** When two people cannot connect directly (one is behind a provider's shared address, CGNAT, the other behind an ordinary home router), Backseat now punches a hole through the NAT by itself and connects voice or the stream through it, with no relay server in between: the sound and video go straight from one computer to the other. It starts when the direct try gives up (about 20 seconds) and takes a few seconds more. The video window stays open meanwhile.
- **You see how each connection stands.** By a person in voice, on a stream's tile and in your viewers list: a quiet spinner while connecting, a yellow lightning bolt while punching through the NAT, and a small grey link that stays while the connection goes through a punched hole. Hover them for a word on what they mean.
- **Voice delay no longer grows in long sessions.** Sound that comes faster than it is played (two clocks that differ a little) is trimmed in pauses down to a small cushion, so a voice is not seconds late after an hour.
- **Beta versions, if you want them.** *Settings → Updates → Get beta versions*. Turned off (the default) you get stable versions only; turning it off later does not go back by itself, you update when a stable version newer than yours comes out.

## 0.2.26

- **Remote control through a local API.** Turn it on in *Settings → Remote control*: phones, a Stream Deck, scripts or AI agents on your computer or your home network can see your rooms, who is in them, voice and streams, and open a room, join or leave voice, mute or deafen, set a person's or a stream's volume, start, change or stop your stream, and watch someone. Every call needs a token; it shows as dots until you ask, so it does not leak on a stream, and a new token cuts off the old one. Off by default. The calls are described in [API.md](API.md).
- **Stop, then Watch the same stream at once** no longer ends the new watch a moment later.
- **The Change dialog of a running stream** starts from what actually runs, and keeps its resolution until you pick another source.
- **Leave while Backseat is joining a room again** after a lost connection now really leaves (it came back, or said "Lost the connection"), and that rejoin no longer pushes aside a room or a direct connection you opened meanwhile.

## 0.2.25

- **Fixed: in 0.2.24 viewers got only half of a stream's sound** (it sounded broken from the start) when the streamer shared all sound. The streamer's mixer is back to sending every piece; the fix of 0.2.24 (sound that no longer drifts and breaks up after a while) stays.

## 0.2.24

- **A stream's sound no longer breaks up after a while.** With "all sound" shared, the sound of a program could drift in time until the streamer's mixer threw most of it away: viewers heard it chopped, quieter, or almost gone, and only joining again helped. Each program's sound now follows the stream's own clock, so it cannot drift. If the mix still comes out much quieter than what it mixes, Backseat starts the captures again by itself.
- **Voices and other sounds have 30 ms of room** before the mixer gives up on a late piece, so a busy computer no longer makes a voice crackle. Voices play 30 ms later; you will not hear the difference.
- The log now shows, once a minute, how loud each voice and the stream came in and what went out to the speakers, and when a video window shows fewer frames than arrive.

## 0.2.23

- **Diagnostics for crackling sound.** Some users hear a stream's sound or a voice start to crackle after a pause, until they join again. This version changes nothing in the sound; it writes to the log where the sound's timing breaks (each program's capture, the mix and the encoder on the streamer's side; the received stream and voices, and the speakers, on the listener's side) and what the jitter buffers do. If you hear it, send your newest log from `%LOCALAPPDATA%\Backseat\logs` (and ask the streamer for theirs) soon: the app keeps only the last 5.

## 0.2.22

- **New noise suppression: DeepFilterNet3**, a neural network that keeps the voice natural and removes noise, hums and whines much better than RNNoise did. It replaces RNNoise and is the default; a saved RNNoise choice switches to it, and a chosen WebRTC level (Low…Very high) stays until you pick *Neural*. Your voice reaches others 20 ms later than with RNNoise (streams are not affected); it takes about 4% of one CPU core on a recent processor.
- **How hard it cuts** (*Settings → Voice*, under the noise suppression): *Medium* by default; *Strong* removes the most noise but may swallow quiet word ends; *Soft* keeps quiet speech and leaves a little noise. It changes at once, also in voice, without rejoining.
- *Remove the whine* and *Cut high frequencies* are gone: the new denoiser handles both better. Cuts they made before no longer apply.
- Changing voice settings twice quickly no longer loses the second change, and leaving voice or switching rooms while voice rejoins after a settings change no longer leaves the microphone open or a room online.

## 0.2.21

- **A stream made fullscreen from inside the app no longer shows as a separate window** in Alt-Tab and the taskbar; Alt-Tab to Backseat brings it back. Back from fullscreen, it returns to its place in the app. A video popped out into its own window shows the app's icon.
- **The go-live dialog shows your monitors as Windows lays them out**, to scale (side by side, above or below); click one to stream it. The primary monitor is picked first.
- **A stream's sound plays on the speakers chosen for voice** (Settings → Voice) and moves with them when you change them while watching. If those speakers are not there, it plays on the default ones.
- **Muting a stream or setting its volume is remembered**: every stream starts that way, also after a restart.
- Settings → Updates has a **What's new** button that opens the release notes.

## 0.2.20

- **The stream no longer freezes when a program whose sound you share closes.** Before, with "all sound" or one program's sound, closing that program could stop the picture and sound for every viewer.
- **Sound that goes silent comes back by itself.** With all sound shared, if a program plays but its captured sound is silent for 4 s, Backseat starts capturing it again; if every program is heard but the mix sent to viewers is silent, all of them start again. Before, the stream stayed silent until a viewer left and joined again.
- The bitrate and loss on the stream badge no longer drop to 0 after a network stall of a few seconds.
- The log now shows the level of each shared program and of the stream's sound once a minute, to find such cases.

## 0.2.19

- **Video in its own process:** a friend's stream is decoded and shown by a separate process (`backseat.exe --video-process`). If the video decoder or driver crashes, only the video stops, never the whole app; it starts again by itself within 1–3 s. If it keeps failing (4 crashes in a minute, or 3 starts in a row without a picture), the watch ends with "The video stopped working". Latency is the same as before; it takes about 30 MB more memory.
- **Zoom in fullscreen:** with the video itself in fullscreen, the mouse wheel over the picture zooms in (up to 4×) toward the cursor. Over the panel, or outside fullscreen, the wheel still sets the volume. Zoom resets when you leave fullscreen.
- The video window is no longer offered as a source to stream.
- A second click on Watch while the stream is opening no longer starts a second watch or shows an error.
- Fullscreen and pop-out show their new state at once.
- The log now says when the picture stops for a while or the stream's sound goes missing, to find those rare cases.

## 0.2.18

- Closing the window you stream now ends the stream, and you are told why. Before, viewers kept its last frame, and changing the source afterwards showed them nothing.
- Changing the source of a running stream can no longer freeze the app: a window that does not stop or start capturing in time is left behind, and a source that cannot start keeps the old one live and shows why.

## 0.2.17

- **See what you stream:** while you are live, a small preview of your stream sits next to the viewer count. It runs only while the Backseat window is in front (behind a game it costs nothing), also before anyone watches.
- Fixed: changing the window, monitor or frame rate of a running stream failed (*Apply* seemed to do nothing and the dialog stayed open). A failed *Apply* now shows why, above the buttons.
- The "… in its own window" line no longer flashes at the start of watching or after *Stop*, and sits in the middle of the box instead of being cut off at its edge.
- Your own *Stop* (or closing a popped-out video) no longer says "the stream ended: stopped".

## 0.2.16

- **Starts with Windows**, hidden in the tray, so friends can find you in voice and rooms. On by default; *Settings → General* turns it off. The uninstaller removes it.
- Voice comes back by itself after trouble: someone who joined or left voice while your connection to the server was down, a friend whose app crashed and came back, or a connection that broke (another network) no longer leaves two people "in voice" who cannot hear each other.
- Changing the microphone or its processing (or *Remove the whine*) keeps your voice in its own room; before, it moved to the room you had open and closed the other one.
- A double click on *Join voice* no longer opens it twice (and leaves some people unheard).
- The voice threshold listens after the noise suppression and the whine's cuts: a whine they remove no longer keeps your microphone open.
- Leaving voice in a room you had switched away from closes that room (your place is kept 20 s), instead of leaving you online there.
- *Hear yourself* stops when the settings close or the window goes to the tray, also during *Remove the whine*.
- Switching speakers no longer silences the app; speakers that do not open keep the current ones; unplugged speakers no longer stop the app's sound. A lost microphone is shown.
- A failed join (an ended or wrong invite, a server that does not answer) keeps you in the room you were in.
- An invite that leads to a server you have not used before opens the join form showing that server, instead of connecting by itself.
- Connecting to a server that does not answer gives up after 10 s instead of waiting forever.

## 0.2.15

- Fixed in this release (it was broken in 0.2.13 and 0.2.14): a stream of the whole system's sound sent silence. The programs' sound was taken but lost in the mixer.
- Windows' own sound engine (audiodg) is never taken into a stream's sound.
- **RNNoise is the noise suppression by default**: a small neural network, stronger than before on hums, whines and other noise that is not hiss. The previous levels stay a choice in *Settings → Voice*.
- **Remove the whine** (*Settings → Voice*, next to *Hear yourself*): stay quiet for 3 seconds and a steady whine or hum of your microphone (ground, USB) is found and cut out with narrow filters, also while you speak. A whine made of many tones (multiples of one) is cut whole. *Reset* takes it back.
- New option: *Cut high frequencies (above 8 kHz)*, for a high whine; speech needs little of that range.
- The installer is about 2 MB larger (the denoiser and the filters).

## 0.2.14

- Another copy of Backseat is never taken into a stream's sound nor offered to exclude (it showed up in that list when a second copy ran).
- *Settings → Streaming*: the list to add exclusions from is now called "Programs with sound": it shows every program that has sound open, also while it is quiet.

## 0.2.13

- **Your voice chat no longer gets into your stream through sound software.** With SteelSeries Sonar, GoXLR, Wave Link, Voicemeeter and the like, the voices you hear were played again by that software and went into a stream of the whole system's sound. Now the system's sound is taken one program at a time, leaving out Backseat and such sound routers.
- *Settings → Streaming* lists the programs whose sound never goes into such a stream. Discord is there at first (take it out with ✕); programs playing sound now can be added with one click.
- Fixed in this release: *Hear yourself* (0.2.12) did not start in the installed app, and with sound software it could play where you did not hear it. It now plays where voices and streams do, and its meter moves on its own, in push-to-talk too.
- The settings window is larger, and the voice settings are laid out in two columns so everything about the microphone fits on one screen.

## 0.2.12

- **Hear yourself.** *Settings → Voice → Hear yourself* plays your microphone back the way others hear it (processed, a moment later), with its level on the meter, also outside voice. It stops when the settings close.
- *Settings → Voice* now has the microphone's processing: noise suppression (off, low, normal, high, very high), echo cancelling, and evening out your microphone's loudness. Changes apply at once.
- A person's volume menu (click or right click in the voice list) and a room's menu show above the video; they were hidden behind it.

## 0.2.11

- Fixed in this release (it was broken in 0.2.9 and 0.2.10): in a quiet room the app reconnected to the server every few seconds and showed "Reconnecting…" again and again. The hosting's proxy keeps the server's pings from the app, so the new check saw silence; the app now pings the server itself every second.

## 0.2.10

- Invite links bring their server. A room you open from an invite link (clicked or pasted) is on the server that link came from, whatever server is in your settings. Before, a friend with another server in the settings (or none) could not get into the room. Each room keeps its own server.

## 0.2.9

- A connection to the server that silently stops passing data (it happened through the hosting's proxy for ~25 s) is noticed within 6 s and made again, so your place in the room is kept. Before, the app learned of it only after the server had given the place away, and showed "Lost the connection to the server".
- If the server did give your place away, Backseat joins the room again by itself ("Reconnecting…") instead of stopping with an error. A stream you watched, your own stream and voice do not come back by themselves in that case.
- Updates show across the top of the window: "Downloading Backseat X…" with a moving bar while it downloads (it restarts by itself), or "Version X is available" with *Update now*. The arrow in the rooms list is gone.

## 0.2.8

- **Voice chat.** Every room has a voice chat: press *Join voice* in the list on the left. Echo cancelling and noise suppression let you talk over speakers, no headset needed. The voice goes directly between you, as the video does.
- In voice: your microphone and sound off and on (others see it), who is speaking, a volume for each person (click or right click them), and sounds when someone joins, goes live or starts watching (can be turned off).
- *Settings → Voice*: the microphone and the speakers, voice activity or a push-to-talk key, and the threshold above which you are heard, with a live meter. *Keep streams' sound out of my microphone* is there too, for speakers without headphones (off by default: stream sound then comes about 20 ms later, and it applies to streams opened after turning it on).
- Voice also keeps a room going in the background, like watching and streaming: switch rooms and the call goes on; the bar at the bottom left says which room it is in. Voice, watching and streaming happen in one room at a time.
- **Temporary rooms.** A room can come from a link that carries its own end time (`…/t/XXXX-XXXX-XXXX-XXXX-XXXX`, a 20-symbol code). Opening or pasting it joins like any invite, and the room takes its name from the link. When the time is up, nobody new gets in and everyone still inside is taken out with "This temporary room has ended."; the room then leaves the list on the left (also when the app was closed at that moment). Such links are made by the server's owner; the server keeps no list of them.
- People in voice show the hand cursor and light up under the mouse.

## 0.2.7

- **Rooms keep going in the background.** Switching to another room while you watch or stream keeps the room you left connected: your stream goes on for your viewers, and the stream you watch is there again as it was when you come back, with no new join. Such a room has a green dot on the left. A video popped out into its own window stays open.
- A room where you did nothing closes when you switch away, but the server keeps your place for 20 seconds: coming back within that time takes it again.
- Watching and streaming happen in one room at a time: starting either in another room stops it in the room left in the background.

## 0.2.6

- Switching rooms no longer drops you out of the room you switch to: the room you left was taken for a lost connection, which closed the new room and showed "Lost the connection to the server".
- While the connection to the server is being restored, a line says so ("Reconnecting…"); your place in the room is kept meanwhile.
- The quality lists under the video show above it: opening upwards they were hidden behind the video. While a list is open the video steps aside.
- No Apply button: a picked quality is asked for by itself 1.5 s after the last change (changing both the size and the bitrate restarts the streamer's encoder once). Picking "As streamed" again now goes back to the streamer's own quality.

## 0.2.5

- **Stream badge.** A small badge in the top right corner of the video shows the quality, bitrate and codec (`1080p60 · 12.4 Mbit/s · AV1`). Its dot is green while frames come as they should and amber when fewer come (the frame rate is then shown as a number) or packets are lost. **F3** shows or hides it; **Shift+F3** opens the detailed stats as F3 did before.
- F3, Shift+F3, F11 and Esc work anywhere in the app window, not only after clicking the video. The badge and the stats are one setting for all streams you watch, and a stream you open next starts with it.
- The video window's volume bar and buttons respond at once: they were redrawn only with the next video frame (at 30 fps a click showed up to 35 ms later, and the bar jumped while dragging). Median from input to screen now about 6 ms.
- Fixed in this release (it was broken in 0.2.4): after using the video window's volume bar, the mouse stayed captured by the video, the hand cursor showed everywhere and the rest of the window could not be clicked.
- Switching fullscreen is about three times faster (median 47 ms instead of 155 ms), and the misplaced text that flashed in the video's place during the switch is gone.
- A loading animation and the connection status show in the video's place until the first frame, instead of a black rectangle.
- Resizing the window no longer stretches the video for a moment and then jumps: the picture keeps its proportions at every size.
- The line under the video (the frame rate warning, hints) keeps its height, so the layout no longer jumps when a warning appears or goes away.
- The Stats button under the video changes its colour at once, not up to a second later.

## 0.2.3

- Fullscreen opens on the monitor the app is on: from a monitor other than the primary one it went fullscreen on the primary monitor.
- The sound and fullscreen buttons inside the video window show the hand cursor.

## 0.2.2

- The window list for going live no longer shows hidden windows of suspended Windows apps (Settings, Windows Input Experience, ApplicationFrameHost).
- Buttons, checkboxes and lists show the hand cursor.

## 0.2.1

- The go-live dialog keeps the codec from *Settings → Streaming*: AV1 chosen there was replaced with H.265 when the dialog opened right after start.
- Your name and status at the bottom left stay on one line (a long name ends with "…"); the go-live button there is an icon now.

## 0.2.0

- **A native window instead of the webview.** Backseat now draws its own window; Microsoft Edge WebView2 is no longer needed, and the app runs as one process instead of seven. It uses about 80–140 MB less memory (in a room, watching or streaming) and less processor time while watching.
- Your rooms, settings and language carry over from 0.1.9. Coming straight from 0.1.8 or older, the room list starts empty: join your rooms again with their invites.
- The join form scrolls when it is taller than the window (a direct connection's texts in a small window), and a long list of rooms on the left scrolls instead of squeezing.
- Uninstalling keeps your rooms and settings, as before.

## 0.1.9

- Your rooms and settings are now also kept in `%LOCALAPPDATA%\Backseat\state.json`, so later versions can carry them over.

## 0.1.8

- **Direct connection (beta).** Two people can connect with no server at all: one makes an invite, the other answers, and you swap these two texts once through any messenger. Then either of you can stream to the other, both at once too. Only for two people and with no reconnection: see the README for what to know before using it.
- **Short codes for direct connections.** Instead of the long text you can send an 8-character code like `K7Q2-9XMB`, valid for 5 minutes, with a countdown next to it. The text stays on a small server for those 5 minutes; untick *Make a short code* to keep it off any server. If the server does not answer within a few seconds, the full text is shown as before, and pasting a full text always works.
- **Open the log folder** from *Settings → General*, to send logs with a bug report.
- The form of a direct connection starts over when the connection ends.
- A stray "null" no longer shows under your stream's numbers, and the info under a watched stream no longer scrolls when it fits.
- The join form no longer jumps to the invite-code tab when reopening the last room fails at start while you are on another tab.
- The installer now includes what direct connections need, and the license notes list dav1d and the GStreamer Rust plugins.

## 0.1.7

- **Default settings for streaming and watching.** Settings → Streaming picks resolution, frame rate, bitrate, codec and sound in advance every time you go live. Settings → Watching sets the most you want to receive: a stream asks for that from the start, so a 50 Mbit/s stream comes to you at 12 if that is your limit.
- **A window's own sound by default.** Streaming a window now picks that program's sound only; a screen picks the system sound. Change it in Settings → Streaming.
- **No double name after a crash or an update.** Backseat remembers its place in the room and takes it back when it starts again, and it tells the server when it quits.

## 0.1.6

- **A broken connection to the server no longer ends the stream.** If the connection to the signaling server drops (it happens with hosted servers now and then), Backseat reconnects in the background and takes its place back; streams go on, and nobody in the room sees you leave. Before, the streamer's app could close at that moment.
- **Streams start faster.** A viewer who joins a running stream gets the picture within a second instead of after up to two.
- Cleaner log files: harmless start-up messages are counted instead of written out.

## 0.1.5

- **New icon** for the app, its window, the tray and the installer.
- **Better picture on AMD (H.265).** The encoder uses its quality preset: a slightly sharper picture at the same bitrate, with the same latency. AMD H.264 stays as it was: its low-latency mode would fix the blur after key frames but went about 50% over the chosen bitrate.

## 0.1.4

- **Better picture at low bitrates (NVIDIA).** The encoder's rate buffer now holds 8 frames instead of one. Key frames (every 2 s) no longer turn the picture blurry for half a second, H.265 keeps to the chosen bitrate instead of going 13–34% over, and the latency stays the same.
- Sound changes made from the video's own controls are written to the log.

## 0.1.3

- **Updates.** Backseat checks GitHub for a new version at start and installs it (the installer is checked against its SHA-256 first). Turn this off, or check by hand, in Settings → Updates.
- **Tray.** Closing the window keeps Backseat running in the tray; use the tray icon's menu to quit.
- **Settings.** A settings window (the gear next to Go live): default signaling server, language, close to tray, updates.
- **Change a stream while live.** The Change button next to End stream switches the screen or window, the resolution, frame rate, bitrate or which program's sound, and viewers stay connected. Viewers watching at the streamer's quality follow it up or down; viewers who picked a lower quality keep it unless it is now above the new maximum.
- **Fullscreen fix.** Going in and out of fullscreen several times could freeze the app and the stream; it no longer does.
- **Sound controls on the video.** Moving the mouse over a stream shows mute, volume and fullscreen buttons, also in fullscreen; the mouse wheel changes the volume.
- The room list scrolls when it is long instead of shrinking the icons.

## 0.1.2

- Wide streams keep the source aspect ratio instead of being stretched.
- The default stream resolution follows the picked screen or window.
- Only encoders that really work on this computer are offered; AMD (AMF) H.265 runs in
  low-latency mode.
- Opening an invite link twice no longer starts a second copy of the app: one app runs
  per user.
- The installer and the uninstaller close a running Backseat first, so its files can be
  replaced.

## 0.1.1

- AV1 streaming. Viewers without hardware AV1 decoding decode it on the CPU.
- Rooms by invite code: create a room with a random code, join by code or by a link;
  invite links open the app (`backseat://`).
- Saved rooms in a rail on the left; video plays inside the main window, and each stream
  can be popped out into its own window.
- Mute button for each watched stream.
- The app is now called Backseat; an install of the old "streamer" build is replaced.
