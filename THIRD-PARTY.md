# Third-party software

Backseat itself is under the MIT License (`LICENSE`). What is below keeps its own licenses.

Backseat for Windows ships the following third-party software next to `backseat.exe`.
Their license texts are in the `licenses` folder of the installation.

## GStreamer and its libraries (LGPL)

The GStreamer libraries and plugins are licensed under the GNU Lesser General Public
License, version 2.1 or later (the texts in `licenses/gstreamer-1.0`,
`licenses/gst-plugins-base-1.0`, `licenses/gst-plugins-bad-1.0`; the plugins from
gst-plugins-good, for which GStreamer's build has no folder, are under the same license).
Two of the plugins, `gstdtls.dll` and `gstsctp.dll`, are under a BSD license. GLib,
GObject, GIO, GModule and proxy-libintl are under the LGPL as well, libnice under LGPL 2.1 or
MPL 1.1.

- Version: GStreamer 1.28.10, the official MSVC x86_64 build from
  <https://gstreamer.freedesktop.org/download/>.
- Source code: <https://gstreamer.freedesktop.org/src/> (gstreamer, gst-plugins-base,
  gst-plugins-good, gst-plugins-bad, version 1.28.10) and the build recipes in cerbero,
  <https://gitlab.freedesktop.org/gstreamer/cerbero>, tag `1.28.10`.
- These libraries are used unmodified and linked dynamically: each is a separate DLL in
  the installation folder (plugins in `gstreamer-1.0`) and can be replaced with a
  compatible build of your own.

## GStreamer Rust plugins

The plugins `gstrsrtp.dll` (RTP for AV1, under the MPL 2.0) and `gstdav1d.dll` (AV1 decoding
with dav1d, under the MIT license) come from gst-plugins-rs (texts in `licenses/gst-plugins-rs`). They are used unmodified, from the same
GStreamer 1.28.10 build; source: <https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs>.

## Voice noise suppression

The microphone's denoiser is DeepFilterNet3 by Hendrik Schröter
(<https://github.com/Rikorose/DeepFilterNet>, tag `v0.5.6`), MIT or Apache 2.0 (texts in
`licenses/DeepFilterNet`). Its `libDF` code, trimmed to real-time inference, and its
DeepFilterNet3 model are built into `backseat.exe` (`crates/deep_filter` in this repository).

## GPUI on Windows

`gpui_platform_windows` 0.3.0 by Zed Industries (<https://crates.io/crates/gpui_platform_windows>),
Apache 2.0, is built into `backseat.exe` with one change of ours, described in
`third_party/gpui_platform_windows/BACKSEAT.md`: a window where nothing changes does not wake the
processor.

## Other native libraries

| Library | DLL | License |
|---|---|---|
| OpenSSL 3.5.10, built from its unmodified source by `tools/build-openssl.ps1` | `libcrypto-3-x64.dll`, `libssl-3-x64.dll` | Apache 2.0 |
| libsrtp | `srtp2-1.dll` | BSD 3-clause |
| Opus | `opus-0.dll` | BSD 3-clause |
| ORC | `orc-0.4-0.dll` | BSD 2-clause |
| PCRE2 | `pcre2-8-0.dll` | BSD 3-clause with exception |
| libffi | `ffi-7.dll` | MIT |
| zlib | `z-1.dll` | zlib |
| usrsctp (inside `gstsctp-1.0-0.dll`) | | BSD 3-clause |
| dav1d (AV1 decoding on the CPU) | `dav1d.dll` | BSD 2-clause |
| FLAC | `flac-8.dll` | BSD 3-clause |
| Ogg | `ogg-0.dll` | BSD 3-clause |
| Vorbis | `vorbis-0.dll`, `vorbisenc-2.dll` | BSD 3-clause |
| libvpx (VP8 and VP9; inside `gstvpx.dll`) | | BSD 3-clause |
| mpg123 (MP3), unmodified; source: <https://www.mpg123.de> | `libmpg123-1.dll` | LGPL 2.1 |
| bzip2 | `bz2.dll` | bzip2 (BSD-like) |
| WebRTC audio processing (voice chat: echo cancelling, noise suppression; inside `gstwebrtcdsp.dll`) | | BSD 3-clause |
| Microsoft Visual C++ runtime | `vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll` | Microsoft Visual Studio redistributable |

## Rust crates

`backseat.exe` is built from Rust crates published on crates.io, under MIT, Apache 2.0,
BSD, zlib, ISC, Unicode, Unlicense, CC0, Boost, CDLA-Permissive 2.0 and MPL 2.0 licenses (the
MPL 2.0 crates are used unmodified; their source is on crates.io). The full list with each crate's
license is in `licenses/rust-crates.txt`, the license texts in `licenses/rust-crates-licenses.txt`.

## The web page

The page (`web` in this repository) has no JavaScript of others. Its chat engine is built from Rust
crates (`crates/chat-web`); *Licenses* in its settings shows their license texts, which
`web/build.sh` collects.

## User interface

The window is drawn with GPUI (from the Zed editor, Apache 2.0) and gpui-component (Apache
2.0), with Lucide icons (ISC); they are among the crates in `licenses/rust-crates.txt`.

## The pictures in the README

The game in the pictures (`.github/readme`) is SuperTuxKart 1.4 (<https://supertuxkart.net>), by the
SuperTuxKart Team and its artists. Its code is under GPL 3 or later, most of its art under
CC BY-SA 3.0 or 4.0. The game is not part of Backseat.
