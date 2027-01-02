# gpui_platform_windows 0.3.0, changed

A copy of [gpui_platform_windows 0.3.0](https://crates.io/crates/gpui_platform_windows/0.3.0)
(Apache-2.0, `LICENSE-APACHE`). `Cargo.toml` at the root of the repository puts it in the place
of the one from crates.io.

Why: upstream waits for every vsync and invalidates every window on each, also when nothing in it
changes and when it is minimized or in the tray. On a 174 Hz monitor that woke the processor
more than a thousand times a second for a still window.

What is changed, each place marked by its use of `frame_demand`:

- `src/frame_demand.rs` is new: what a window wants, and the bell that wakes the vsync thread.
- `src/platform.rs`: the vsync thread sleeps while no window wants a frame, and invalidates only
  those that do. Once a second it looks at all of them anyway.
- `src/window.rs`: `schedule_frame` and `frame_waker`, which GPUI calls on every platform and
  which upstream leaves empty on Windows.
- `src/events.rs`, `src/direct_manipulation.rs`: a window being shown or resized, and touchpad
  gestures, ask for frames themselves.

To drop it: remove this folder, the `[patch.crates-io]` entry and the `frame_demand` module in
`crates/app-gpui/src/main.rs`, once upstream does the same.
