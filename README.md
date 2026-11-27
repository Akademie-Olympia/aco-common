# aco-common

Shared Rust crate of the native ACO apps (files, PDF, editor, LaTeX, images, music, video, settings). Apps depend on
it through Git and pin the exact commit in their `Cargo.lock` (`cargo update -p aco-common` to move on).

| Module | Feature | What it does |
| --- | --- | --- |
| crate root | – | start a libadwaita app with files from the command line or the file manager (`run`), shortcuts (`action`), file dialogs, toasts, small helpers |
| `appearance` | – | system theme or the app's own style: follows `~/.config/aco/theme/gtk-4.0/tokens.conf` (rendered by aco-theme through aco-gtk4) live; per app: profile, light/dark, accent, transparency with opacity and an own CSS file; one settings page "Darstellung" |
| `player` | `player` | GStreamer playbin wrapper with gtk4paintablesink (music and video) |
| `pdf` | `pdf` | safe wrapper around poppler-glib (PDF reader, LaTeX preview); links `poppler-glib` only with this feature |

```toml
aco-common = { git = "https://github.com/Akademie-Olympia/aco-common.git", features = ["player"] }
```

```rust
let appearance = aco_common::appearance::Appearance::init("aco-files"); // once, at startup
preferences.add(&appearance.page());                                    // "Darstellung" page
```

Appearance files: `~/.config/aco/apps/<app>.conf` (choices; empty values follow the system) and
`~/.config/aco/apps/<app>.css` (own CSS, loaded last, reloaded on save). With transparency, window, header bar,
sidebar and view backgrounds become translucent (Hyprland blurs behind them); popovers and dialogs stay solid.

How to build, theme and test the apps: [docs/NATIVE-APPS.md](https://github.com/Akademie-Olympia/aco-dev/blob/develop/docs/NATIVE-APPS.md)
in aco-dev. [MIT licence](LICENSE).
