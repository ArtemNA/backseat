# Backseat in a browser (in the making)

The start of a phone version: voice, chat and watching, installed from a link. It is not
hosted anywhere and is in no release.

What is here:

- `index.html`, `src/main.js`, `src/install.js`, `src/strings.js`: the page that installs it (a
  button on Android and PCs, the steps on an iPhone).
- `src/room.js`: a place in a room on the signaling server, taken back after a break.
- `src/links.js`: the one connection with each member, as `crates/media` makes it.
- `src/sdp.js`: what has to be rewritten between a browser's SDP and the app's.
- `sw.js`, `manifest.webmanifest`, `icons`: what a browser needs to install it.

What is not: the rooms' screens, the chat (its frames go through `links.js` untouched), signing
in with the app's profile, voice and stream controls.

No build step and no packages. Tests, with Node 22 or newer:

    cd web
    node --test

They cover `sdp.js`, `room.js` and `install.js`. `links.js` needs a real browser and the app on
the other side.
