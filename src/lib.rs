//! Shared parts of the ACO media tools.
//!
//! Every app is a libadwaita application, so it follows the ACO theme
//! (aco-gtk4 renders the libadwaita colours from aco-theme) without any code
//! of its own. This crate holds what the apps have in common: starting the app
//! with files from the command line or the file manager, keyboard shortcuts,
//! file dialogs, small helpers, the appearance (system theme or own style,
//! transparency), the GStreamer player used by music and video and PDF
//! rendering for the PDF reader and the LaTeX preview.

pub mod appearance;
pub mod i18n;
#[cfg(feature = "pdf")]
pub mod pdf;
#[cfg(feature = "player")]
pub mod player;

use adw::prelude::*;
use gtk::{gio, glib};

/// Start an app that opens files: `build` is called with the files given on
/// the command line or by the file manager (empty when started plainly).
/// A `unique` app (the music player) hands files to the running instance;
/// the others open a new window per start.
pub fn run(
    app_id: &str,
    unique: bool,
    build: impl Fn(&adw::Application, &[gio::File]) + 'static,
) -> glib::ExitCode {
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN;
    if !unique {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder()
        .application_id(app_id)
        .flags(flags)
        .build();
    let build = std::rc::Rc::new(build);
    app.connect_activate({
        let build = build.clone();
        move |app| build(app, &[])
    });
    app.connect_open(move |app, files, _| build(app, files));
    app.run()
}

/// Add app-specific styles. They only use libadwaita's named colours, so they
/// follow the ACO theme; the user's gtk.css still wins.
pub fn style(css: &str) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// A window that explains why the app cannot work (e.g. a missing plugin).
pub fn fatal(app: &adw::Application, title: &str, message: &str) {
    let page = adw::StatusPage::builder()
        .icon_name("dialog-error-symbolic")
        .title(title)
        .description(message)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    adw::ApplicationWindow::builder()
        .application(app)
        .default_width(480)
        .default_height(360)
        .content(&view)
        .build()
        .present();
}

/// Register an application action with keyboard shortcuts.
pub fn action(
    app: &adw::Application,
    window: &impl IsA<gio::ActionMap>,
    name: &str,
    accels: &[&str],
    f: impl Fn() + 'static,
) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| f());
    window.add_action(&action);
    app.set_accels_for_action(&format!("win.{name}"), accels);
}

/// A flat header-bar button with an icon and a tooltip.
pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tooltip));
    button
}

/// Show a short message at the bottom of the window that contains `widget`.
pub fn toast(widget: &impl IsA<gtk::Widget>, message: &str) {
    if let Some(overlay) = widget
        .ancestor(adw::ToastOverlay::static_type())
        .and_then(|w| w.downcast::<adw::ToastOverlay>().ok())
    {
        overlay.add_toast(adw::Toast::new(message));
    }
}

/// Ask for files to open; `mime` limits the choice (e.g. "audio/*").
pub fn open_files(
    window: &impl IsA<gtk::Window>,
    title: &str,
    mime: &[&str],
    done: impl Fn(Vec<gio::File>) + 'static,
) {
    let filter = gtk::FileFilter::new();
    for m in mime {
        filter.add_mime_type(m);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title(title)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    dialog.open_multiple(Some(window), gio::Cancellable::NONE, move |result| {
        if let Ok(list) = result {
            done(list.iter::<gio::File>().flatten().collect());
        }
    });
}

/// "3:07" or "1:02:45".
pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A folder of the user (Music, Pictures, Videos) with a fallback in $HOME.
pub fn user_dir(kind: glib::UserDirectory, fallback: &str) -> std::path::PathBuf {
    glib::user_special_dir(kind).unwrap_or_else(|| glib::home_dir().join(fallback))
}

/// Files in `dir` whose MIME type starts with `prefix` ("image/", "video/"),
/// sorted by name; used for "next" and "previous" in a folder.
pub fn siblings(dir: &std::path::Path, prefix: &str) -> Vec<std::path::PathBuf> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .filter(|p| {
                    let (mime, _) = gio::content_type_guess(Some(p), None);
                    gio::content_type_get_mime_type(&mime).is_some_and(|m| m.starts_with(prefix))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    files
}

/// ~/.local/state (or $XDG_STATE_HOME), for remembered positions and the like.
pub fn state_home() -> std::path::PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| glib::home_dir().join(".local/state"))
}

/// A toast overlay around `child`, so `toast()` works inside it.
pub fn toast_overlay(child: &impl IsA<gtk::Widget>) -> adw::ToastOverlay {
    let overlay = adw::ToastOverlay::new();
    overlay.set_child(Some(child));
    overlay
}

/// A directory below ~/.cache/aco/ or ~/.local/state/aco/, created on demand.
pub fn data_dir(base: std::path::PathBuf, name: &str) -> std::path::PathBuf {
    let dir = base.join("aco").join(name);
    let _ = std::fs::create_dir_all(&dir);
    dir
}
