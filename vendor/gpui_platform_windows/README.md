# Windows platform patch for FlashNote

Source is the `gpui_platform_windows` 0.3.0 crates.io package, SHA-256
`95287a8a84146797f782a341fabb59650cb433cb24c5b02711406c3a5b30b700`.
The package manifest, license and source are included here. The workspace
selects this copy via `[patch.crates-io]`. See `LICENSE-APACHE`.

FlashNote changes

- `src/platform.rs` starts initial graphics device creation alongside component
  initialization. The UI thread receives the result before creating a renderer
  and owns device monitoring, vsync and all window operations.
- `src/window.rs` assigns bounds while hidden, submits the first scene on
  initial activation and then reveals the HWND. Later activation still restores
  minimized windows. A failed placement falls back to a normal show.
- `src/events.rs` exposes the existing paint path inside this crate.

When upgrading GPUI, compare these three files with upstream. Retest blank and
file startup, rapid successive launches, tray restore, minimized activation and
exit on Windows, including the two graphics backends when available. Remove
this override when equivalent behavior is provided upstream. Keep the license
copy in `docs/GPUI-Windows-LICENSE.txt` with any redistributed binary.
