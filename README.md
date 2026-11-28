# aco-common

Shared Rust crate of the native ACO apps (files, PDF, editor, LaTeX, images, music, video, settings). Apps depend on
it through Git and pin the exact commit in their `Cargo.lock` (`cargo update -p aco-common` to move on).

| Module | Feature | What it does |
| --- | --- | --- |
| crate root | – | start a libadwaita app with files from the command line or the file manager (`run`), shortcuts (`action`), file dialogs, toasts, small helpers |
| `i18n` | – | translations: apps are written in English (`tr!("…")`, `ntr`), language files are gettext PO files (`po/<lang>.po`) compiled into the binary; a PO file in `~/.local/share/aco/locale/<lang>/<domain>.po` or `/usr/share/aco/locale/…` adds or overrides a language without rebuilding; language from `LANGUAGE`/`LC_ALL`/`LC_MESSAGES`/`LANG` |
| `appearance` | – | system theme or the app's own style: follows `~/.config/aco/theme/gtk-4.0/tokens.conf` (rendered by aco-theme through aco-gtk4) live; per app: profile, light/dark, accent, transparency with opacity and an own CSS file; one settings page "Darstellung" |
| `player` | `player` | GStreamer playbin wrapper with gtk4paintablesink (music and video): speed 0.25–3× with pitch kept (`RATES`, `set_rate`), chapters from the TOC, DVD menus (`dvd://` + `disc_command`), audio/subtitle tracks, delays and external subtitles |
| `pdf` | `pdf` | safe wrapper around poppler-glib (PDF reader, LaTeX preview); links `poppler-glib` only with this feature |

```toml
aco-common = { git = "https://github.com/Akademie-Olympia/aco-common.git", features = ["player"] }
```

```rust
aco_common::i18n::init("aco-files", &[("de", include_str!("../po/de.po"))]); // first, at startup
let appearance = aco_common::appearance::Appearance::init("aco-files"); // once, at startup
let label = aco_common::tr!("{} files", count);                          // English text, translated
preferences.add(&appearance.page());                                    // "Darstellung" page
```

Appearance files: `~/.config/aco/apps/<app>.conf` (choices; empty values follow the system) and
`~/.config/aco/apps/<app>.css` (own CSS, loaded last, reloaded on save). With transparency, window, header bar,
sidebar and view backgrounds become translucent (Hyprland blurs behind them); popovers and dialogs stay solid.

How to build, theme and test the apps: [docs/NATIVE-APPS.md](https://github.com/Akademie-Olympia/aco-dev/blob/develop/docs/NATIVE-APPS.md)
in aco-dev. [MIT licence](LICENSE).
