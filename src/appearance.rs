//! Appearance of the ACO apps.
//!
//! By default an app follows the system theme: aco-theme renders the resolved
//! palette to `~/.config/aco/theme/gtk-4.0/tokens.conf`, and this module turns
//! it into libadwaita colours and follows every change live (profile,
//! light/dark, accent, transparency). Each app can override that in its
//! settings ("Appearance"): another profile, light or dark, its own accent,
//! transparency on or off with its own opacity, and an own CSS file that is
//! loaded last and reloaded when it changes.
//!
//! Files: `~/.config/aco/apps/<app>.conf` (choices) and `<app>.css` (own CSS).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

/// Profiles shipped with aco-theme, as (name, label).
const PROFILES: [(&str, &str); 4] = [
    ("aco", "ACO"),
    ("graphit", "Graphite"),
    ("kuehl", "Cool"),
    ("warm", "Warm"),
];
const ACCENTS: [(&str, &str); 9] = [
    ("red", "Red"),
    ("orange", "Orange"),
    ("yellow", "Yellow"),
    ("green", "Green"),
    ("cyan", "Cyan"),
    ("blue", "Blue"),
    ("purple", "Purple"),
    ("pink", "Pink"),
    ("graphite", "Graphite"),
];

/// Choices of one app; empty strings mean "like the system".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choices {
    /// "" or a profile name (aco, graphit, kuehl, warm, or any palette file).
    pub profile: String,
    /// "", "light" or "dark".
    pub mode: String,
    /// "", an accent name or "#rrggbb".
    pub accent: String,
    /// "", "on" or "off".
    pub transparency: String,
    /// Window opacity with transparency on; 0 means the system's opacity.
    pub opacity: f64,
}

type Tokens = HashMap<String, String>;
type Listener = Box<dyn Fn(&Appearance)>;

pub struct Appearance {
    app: String,
    choices: RefCell<Choices>,
    colours: gtk::CssProvider,
    custom: gtk::CssProvider,
    transparent: std::cell::Cell<bool>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    pending: RefCell<Option<glib::SourceId>>,
    listeners: RefCell<Vec<Listener>>,
}

fn config_home() -> PathBuf {
    glib::user_config_dir()
}

/// The resolved system theme written by aco-theme.
pub fn tokens_file() -> PathBuf {
    config_home().join("aco/theme/gtk-4.0/tokens.conf")
}

fn apps_dir() -> PathBuf {
    config_home().join("aco/apps")
}

/// "key = value" lines, "#" comments (the aco-theme format).
fn read_conf(path: &Path) -> Tokens {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

/// Folders that may hold aco-theme palettes (`<profile>-<mode>.conf`).
fn palette_dirs() -> Vec<PathBuf> {
    vec![
        config_home().join("aco-theme/palettes"),
        PathBuf::from("/usr/share/arch-dotfiles/aco-theme/palettes"),
    ]
}

fn palette(profile: &str, mode: &str) -> Option<Tokens> {
    palette_dirs()
        .into_iter()
        .map(|dir| dir.join(format!("{profile}-{mode}.conf")))
        .find(|path| path.is_file())
        .map(|path| read_conf(&path))
}

/// Profiles that have palettes for both modes, in a stable order.
pub fn profiles() -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = PROFILES
        .iter()
        .filter(|(name, _)| palette(name, "dark").is_some())
        .map(|(n, l)| (n.to_string(), l.to_string()))
        .collect();
    for dir in palette_dirs() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(profile) = name.strip_suffix("-dark.conf") {
                if !found.iter().any(|(n, _)| n == profile) && palette(profile, "light").is_some() {
                    found.push((profile.to_owned(), profile.to_owned()));
                }
            }
        }
    }
    found
}

fn is_colour(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn rgb(colour: &str) -> (u8, u8, u8) {
    let byte = |i: usize| u8::from_str_radix(&colour[i..i + 2], 16).unwrap_or(0);
    (byte(1), byte(3), byte(5))
}

/// Perceived brightness 0-255, the same formula as aco-theme.
fn brightness(colour: &str) -> u32 {
    let (r, g, b) = rgb(colour);
    (299 * r as u32 + 587 * g as u32 + 114 * b as u32) / 1000
}

fn rgba(colour: &str, alpha: f64) -> String {
    let (r, g, b) = rgb(colour);
    if alpha >= 0.999 {
        format!("rgb({r}, {g}, {b})")
    } else {
        format!("rgba({r}, {g}, {b}, {alpha:.3})")
    }
}

impl Choices {
    fn path(app: &str) -> PathBuf {
        apps_dir().join(format!("{app}.conf"))
    }

    fn load(app: &str) -> Self {
        let conf = read_conf(&Self::path(app));
        let get = |key: &str| conf.get(key).cloned().unwrap_or_default();
        Self {
            profile: get("profile"),
            mode: get("mode"),
            accent: get("accent"),
            transparency: get("transparency"),
            opacity: get("opacity").parse().unwrap_or(0.0),
        }
    }

    fn save(&self, app: &str) {
        let path = Self::path(app);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = format!(
            "# Appearance of {app}, written by its settings (Darstellung).\n\
             # Empty values follow the system theme (aco-theme).\n\
             profile = {}\nmode = {}\naccent = {}\ntransparency = {}\nopacity = {}\n",
            self.profile,
            self.mode,
            self.accent,
            self.transparency,
            if self.opacity > 0.0 { format!("{:.2}", self.opacity) } else { String::new() },
        );
        let _ = std::fs::write(path, text);
    }
}

impl Appearance {
    /// Apply the appearance of `app` (e.g. "aco-files") and keep following
    /// the system theme and the app's own files. Call once, after startup.
    pub fn init(app: &str) -> Rc<Self> {
        let this = Rc::new(Self {
            app: app.to_owned(),
            choices: RefCell::new(Choices::load(app)),
            colours: gtk::CssProvider::new(),
            custom: gtk::CssProvider::new(),
            transparent: std::cell::Cell::new(false),
            monitors: RefCell::default(),
            pending: RefCell::default(),
            listeners: RefCell::default(),
        });
        if let Some(display) = gtk::gdk::Display::default() {
            // Above the user's gtk.css (which imports the system theme), so an
            // app's own choices win; the own CSS file wins over everything.
            gtk::style_context_add_provider_for_display(
                &display,
                &this.colours,
                gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
            );
            gtk::style_context_add_provider_for_display(
                &display,
                &this.custom,
                gtk::STYLE_PROVIDER_PRIORITY_USER + 2,
            );
        }
        this.apply();
        this.watch();
        this
    }

    pub fn choices(&self) -> Choices {
        self.choices.borrow().clone()
    }

    /// Change the choices, save and apply them.
    pub fn set(&self, change: impl FnOnce(&mut Choices)) {
        change(&mut self.choices.borrow_mut());
        self.choices.borrow().save(&self.app);
        self.apply();
    }

    /// Whether windows are see-through right now (apps may adapt, e.g. a
    /// document page stays opaque).
    pub fn is_transparent(&self) -> bool {
        self.transparent.get()
    }

    /// Called after every change (system theme, choices, own CSS).
    pub fn connect_changed(&self, listener: impl Fn(&Appearance) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    pub fn custom_css_path(&self) -> PathBuf {
        apps_dir().join(format!("{}.css", self.app))
    }

    fn watch(self: &Rc<Self>) {
        let files = [
            tokens_file(),
            Choices::path(&self.app),
            self.custom_css_path(),
        ];
        for path in files {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let Ok(monitor) = gio::File::for_path(&path)
                .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            else {
                continue;
            };
            let weak: Weak<Self> = Rc::downgrade(self);
            let is_choices = path == Choices::path(&self.app);
            monitor.connect_changed(move |_, _, _, _| {
                let Some(this) = weak.upgrade() else { return };
                // Settings changed in another window or by hand.
                if is_choices {
                    let loaded = Choices::load(&this.app);
                    if loaded == *this.choices.borrow() {
                        return;
                    }
                    this.choices.replace(loaded);
                }
                this.schedule();
            });
            self.monitors.borrow_mut().push(monitor);
        }
    }

    /// Coalesce bursts of file events (aco-theme rewrites many files).
    fn schedule(self: &Rc<Self>) {
        if self.pending.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            if let Some(this) = weak.upgrade() {
                this.pending.replace(None);
                this.apply();
            }
        });
        self.pending.replace(Some(source));
    }

    fn apply(&self) {
        let choices = self.choices();
        let system = read_conf(&tokens_file());
        let system_mode = system.get("mode").cloned().unwrap_or_else(|| "dark".into());
        let mode = if choices.mode.is_empty() { system_mode.clone() } else { choices.mode.clone() };

        let manager = adw::StyleManager::default();
        manager.set_color_scheme(match choices.mode.as_str() {
            "light" => adw::ColorScheme::ForceLight,
            "dark" => adw::ColorScheme::ForceDark,
            _ if system.is_empty() => adw::ColorScheme::Default,
            _ if system_mode == "light" => adw::ColorScheme::ForceLight,
            _ => adw::ColorScheme::ForceDark,
        });

        // Palette: the system's own tokens, or another profile/mode.
        let follows_system = choices.profile.is_empty() && mode == system_mode && !system.is_empty();
        let mut colours = if follows_system {
            system.clone()
        } else {
            let profile = if choices.profile.is_empty() {
                system.get("theme").cloned().unwrap_or_else(|| "aco".into())
            } else {
                choices.profile.clone()
            };
            palette(&profile, &mode).unwrap_or_default()
        };

        let accent_choice = if choices.accent.is_empty() {
            system.get("accent_name").cloned().unwrap_or_else(|| "blue".into())
        } else {
            choices.accent.clone()
        };
        let accent = if is_colour(&accent_choice) {
            accent_choice
        } else {
            colours
                .get(&accent_choice)
                .or_else(|| system.get("accent"))
                .cloned()
                .unwrap_or_default()
        };
        if is_colour(&accent) {
            let (dark, light) = if mode == "dark" {
                (colours.get("bg").cloned(), colours.get("text").cloned())
            } else {
                (colours.get("text").cloned(), colours.get("surface").cloned())
            };
            let on = if brightness(&accent) > 170 { dark } else { light };
            colours.insert("on_accent".into(), on.unwrap_or_else(|| "#ffffff".into()));
            colours.insert("accent".into(), accent);
        }

        let transparency = if choices.transparency.is_empty() {
            system.get("transparency").cloned().unwrap_or_else(|| "off".into())
        } else {
            choices.transparency.clone()
        };
        let alpha = if transparency == "on" {
            if choices.opacity > 0.0 {
                choices.opacity.clamp(0.3, 1.0)
            } else {
                system.get("opacity").and_then(|o| o.parse().ok()).unwrap_or(0.84)
            }
        } else {
            1.0
        };
        self.transparent.set(alpha < 0.999);

        self.colours.load_from_string(&css(&colours, alpha));
        let custom = std::fs::read_to_string(self.custom_css_path()).unwrap_or_default();
        self.custom.load_from_string(&custom);
        for listener in self.listeners.borrow().iter() {
            listener(self);
        }
    }

    /// The "Appearance" page for an app's settings dialog.
    pub fn page(self: &Rc<Self>) -> adw::PreferencesPage {
        let choices = self.choices();
        let page = adw::PreferencesPage::builder()
            .title(crate::tr!("Appearance"))
            .icon_name("applications-graphics-symbolic")
            .build();

        let colours = adw::PreferencesGroup::builder()
            .title(crate::tr!("Colours"))
            .description(crate::tr!("The default is the system profile (aco-theme); every app can have its own."))
            .build();
        let profiles = profiles();
        let mut labels = vec![crate::tr!("System profile")];
        labels.extend(profiles.iter().map(|(_, l)| crate::i18n::tr(l)));
        let profile = combo(&crate::tr!("Profile"), &labels, profiles
            .iter()
            .position(|(n, _)| *n == choices.profile)
            .map_or(0, |i| i + 1));
        let mode = combo(&crate::tr!("Mode"), &[crate::tr!("System"), crate::tr!("Light"), crate::tr!("Dark")],
            match choices.mode.as_str() { "light" => 1, "dark" => 2, _ => 0 });
        let mut accent_labels = vec![crate::tr!("System")];
        accent_labels.extend(ACCENTS.iter().map(|(_, l)| crate::i18n::tr(l)));
        let accent = combo(&crate::tr!("Accent colour"), &accent_labels, ACCENTS
            .iter()
            .position(|(n, _)| *n == choices.accent)
            .map_or(0, |i| i + 1));
        colours.add(&profile);
        colours.add(&mode);
        colours.add(&accent);
        page.add(&colours);

        let glass = adw::PreferencesGroup::builder()
            .title(crate::tr!("Transparency"))
            .description(crate::tr!("See-through windows with blur behind them (Hyprland)."))
            .build();
        let transparency = combo(&crate::tr!("Transparency"), &[crate::tr!("System"), crate::tr!("On"), crate::tr!("Off")],
            match choices.transparency.as_str() { "on" => 1, "off" => 2, _ => 0 });
        let opacity = adw::SpinRow::builder()
            .title(crate::tr!("Opacity"))
            .subtitle(crate::tr!("1 = opaque; 0 uses the system value"))
            .digits(2)
            .adjustment(&gtk::Adjustment::new(choices.opacity, 0.0, 1.0, 0.02, 0.1, 0.0))
            .build();
        opacity.set_sensitive(choices.transparency != "off");
        glass.add(&transparency);
        glass.add(&opacity);
        page.add(&glass);

        let own = adw::PreferencesGroup::builder()
            .title(crate::tr!("Own style"))
            .description(crate::tr!("Own CSS is loaded last and applied as soon as it changes."))
            .build();
        let edit = adw::ActionRow::builder()
            .title(crate::tr!("Edit own CSS"))
            .subtitle(self.custom_css_path().display().to_string())
            .activatable(true)
            .build();
        edit.add_suffix(&gtk::Image::from_icon_name("document-edit-symbolic"));
        let reset = adw::ButtonRow::builder()
            .title(crate::tr!("Reset to system"))
            .build();
        own.add(&edit);
        own.add(&reset);
        page.add(&own);

        let weak = Rc::downgrade(self);
        let names: Vec<String> = profiles.iter().map(|(n, _)| n.clone()).collect();
        profile.connect_selected_notify(move |row| {
            let value = names.get((row.selected() as usize).wrapping_sub(1)).cloned().unwrap_or_default();
            if let Some(this) = weak.upgrade() {
                this.set(|c| c.profile = value);
            }
        });
        let weak = Rc::downgrade(self);
        mode.connect_selected_notify(move |row| {
            let value = ["", "light", "dark"][row.selected().min(2) as usize].to_owned();
            if let Some(this) = weak.upgrade() {
                this.set(|c| c.mode = value);
            }
        });
        let weak = Rc::downgrade(self);
        accent.connect_selected_notify(move |row| {
            let value = ACCENTS
                .get((row.selected() as usize).wrapping_sub(1))
                .map(|(n, _)| n.to_string())
                .unwrap_or_default();
            if let Some(this) = weak.upgrade() {
                this.set(|c| c.accent = value);
            }
        });
        let weak = Rc::downgrade(self);
        let opacity_row = opacity.clone();
        transparency.connect_selected_notify(move |row| {
            let value = ["", "on", "off"][row.selected().min(2) as usize].to_owned();
            opacity_row.set_sensitive(value != "off");
            if let Some(this) = weak.upgrade() {
                this.set(|c| c.transparency = value);
            }
        });
        let weak = Rc::downgrade(self);
        opacity.connect_value_notify(move |row| {
            let value = row.value();
            if let Some(this) = weak.upgrade() {
                this.set(|c| c.opacity = value);
            }
        });
        let weak = Rc::downgrade(self);
        edit.connect_activated(move |row| {
            let Some(this) = weak.upgrade() else { return };
            let path = this.custom_css_path();
            if !path.exists() {
                let _ = std::fs::write(&path, starter_css(&this.app));
            }
            let context = row.display().app_launch_context();
            let uri = gio::File::for_path(&path).uri();
            if let Err(err) = gio::AppInfo::launch_default_for_uri(&uri, Some(&context)) {
                crate::toast(row, err.message());
            }
        });
        let weak = Rc::downgrade(self);
        let rows = (profile.clone(), mode.clone(), accent.clone(), transparency.clone(), opacity.clone());
        reset.connect_activated(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set(|c| *c = Choices::default());
            }
            rows.0.set_selected(0);
            rows.1.set_selected(0);
            rows.2.set_selected(0);
            rows.3.set_selected(0);
            rows.4.set_value(0.0);
        });
        page
    }
}

fn combo(title: &str, items: &[String], selected: usize) -> adw::ComboRow {
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&items))
        .selected(selected as u32)
        .build()
}

fn starter_css(app: &str) -> String {
    format!(
        "/* Own style of {app}: loaded after the ACO theme and reloaded on save.\n\
         * libadwaita colour names: https://gnome.pages.gitlab.gnome.org/libadwaita/doc/main/css-variables.html\n\
         * Examples:\n\
         *   :root {{ --accent-bg-color: #e06c75; }}\n\
         *   window {{ font-size: 11pt; }}\n\
         */\n"
    )
}

/// libadwaita colours (named colours and CSS variables) from a palette.
/// With `alpha` < 1 the window, header bar, sidebar and view backgrounds
/// become translucent; popovers and dialogs stay solid for readability.
fn css(colours: &Tokens, alpha: f64) -> String {
    let get = |key: &str| colours.get(key).filter(|v| is_colour(v)).cloned();
    let Some(bg) = get("bg") else {
        return String::new();
    };
    let pick = |key: &str| get(key).unwrap_or_else(|| bg.clone());
    let view_alpha = (alpha + 0.08).min(1.0);
    let entries: Vec<(&str, String)> = vec![
        ("accent_color", pick("accent")),
        ("accent_bg_color", pick("accent")),
        ("accent_fg_color", pick("on_accent")),
        ("destructive_color", pick("red")),
        ("destructive_bg_color", pick("red")),
        ("destructive_fg_color", pick("on_accent")),
        ("success_color", pick("green")),
        ("warning_color", pick("orange")),
        ("error_color", pick("red")),
        ("window_bg_color", rgba(&bg, alpha)),
        ("window_fg_color", pick("text")),
        ("view_bg_color", rgba(&pick("surface"), view_alpha)),
        ("view_fg_color", pick("text")),
        ("headerbar_bg_color", rgba(&pick("bg_alt"), alpha)),
        ("headerbar_fg_color", pick("text")),
        ("headerbar_border_color", pick("border")),
        ("headerbar_backdrop_color", rgba(&bg, alpha)),
        ("sidebar_bg_color", rgba(&pick("bg_alt"), alpha)),
        ("sidebar_fg_color", pick("text")),
        ("sidebar_backdrop_color", rgba(&pick("bg_alt"), alpha)),
        ("card_bg_color", rgba(&pick("surface"), view_alpha)),
        ("card_fg_color", pick("text")),
        ("dialog_bg_color", pick("surface")),
        ("dialog_fg_color", pick("text")),
        ("popover_bg_color", pick("surface")),
        ("popover_fg_color", pick("text")),
        ("thumbnail_bg_color", pick("surface")),
        ("thumbnail_fg_color", pick("text")),
    ];
    let mut out = String::from("/* Generated by aco-common (appearance). */\n");
    for (name, value) in &entries {
        out.push_str(&format!("@define-color {name} {value};\n"));
    }
    out.push_str(":root {\n");
    for (name, value) in &entries {
        out.push_str(&format!("  --{}: {value};\n", name.replace('_', "-")));
    }
    out.push_str("}\n");
    out
}
