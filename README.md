# aco-common

Shared Rust crate of the native ACO apps (music, video, images, PDF, editor, files): starting a libadwaita app
with files from the command line or the file manager, keyboard shortcuts, file dialogs, toasts, small helpers, and
(feature `player`) a GStreamer playbin wrapper with gtk4paintablesink for video.

```toml
aco-common = { git = "https://github.com/Akademie-Olympia/aco-common.git", features = ["player"] }
```

[MIT licence](LICENSE).
