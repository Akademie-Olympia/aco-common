//! A media player on top of GStreamer's playbin, shared by music and video.
//!
//! playbin plays every format the installed GStreamer plugins know (with
//! gst-libav: practically all), local files as well as `dvd://` discs and
//! disc images and http(s) streams. Video goes to `gtk4paintablesink`, whose
//! paintable a gtk::Picture shows; music uses no video output, so cover
//! images inside audio files never open a window. Speed changes keep the pitch
//! (scaletempo), interlaced material (DVDs) is deinterlaced.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gst::prelude::*;
use gtk::{gdk, glib};

/// Speeds offered by the apps; 1.0 is normal.
pub const RATES: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];

/// What the player reports to its owner.
#[derive(Debug, Clone)]
pub enum Event {
    /// The current file played to its end.
    Finished,
    /// Playing or paused changed.
    State(bool),
    /// The length of the file became known.
    Duration(f64),
    /// Audio or subtitle tracks became known or changed.
    Streams,
    /// Chapters became known (see `chapters()`).
    Chapters,
    /// Title or artist of a stream changed (internet radio), as "title".
    Title(String),
    Error(String),
}

/// A chapter: title (may be empty) and start in seconds.
#[derive(Debug, Clone)]
pub struct Chapter {
    pub title: String,
    pub start: f64,
}

/// DVD menu commands (sent as navigation events to the disc source).
#[derive(Debug, Clone, Copy)]
pub enum DiscCommand {
    Up,
    Down,
    Left,
    Right,
    Activate,
    Menu,
}

pub struct Player {
    playbin: gst::Element,
    paintable: Option<gdk::Paintable>,
    _watch: gst::bus::BusWatchGuard,
    playing: Cell<bool>,
    rate: Rc<Cell<f64>>,
    /// A jump asked for before the file was ready; done once it is.
    pending: Rc<Cell<Option<f64>>>,
    chapters: Rc<RefCell<Vec<Chapter>>>,
}

fn seconds(time: gst::ClockTime) -> f64 {
    time.nseconds() as f64 / 1e9
}

fn clock(seconds: f64) -> gst::ClockTime {
    gst::ClockTime::from_nseconds((seconds.max(0.0) * 1e9) as u64)
}

/// Chapters of a table of contents (nested editions are flattened).
fn read_toc(toc: &gst::TocRef) -> Vec<Chapter> {
    fn walk(entries: &[gst::TocEntry], out: &mut Vec<Chapter>) {
        for entry in entries {
            if entry.entry_type() == gst::TocEntryType::Chapter {
                if let Some((start, _)) = entry.start_stop_times() {
                    let title = entry
                        .tags()
                        .and_then(|t| t.get::<gst::tags::Title>().map(|v| v.get().to_owned()))
                        .unwrap_or_default();
                    out.push(Chapter { title, start: start as f64 / 1e9 });
                }
            }
            walk(&entry.sub_entries(), out);
        }
    }
    let mut out = Vec::new();
    walk(&toc.entries(), &mut out);
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

impl Player {
    /// A player; with `video` the frames are available as `paintable()`.
    pub fn new(video: bool, on_event: impl Fn(Event) + 'static) -> Result<Rc<Self>, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|_| "GStreamer element playbin is missing (gst-plugins-base)".to_owned())?;
        let paintable = if video {
            let sink = gst::ElementFactory::make("gtk4paintablesink")
                .build()
                .map_err(|_| "gtk4paintablesink is missing (gst-plugin-gtk4)".to_owned())?;
            let paintable = sink.property::<gdk::Paintable>("paintable");
            playbin.set_property("video-sink", &sink);
            Some(paintable)
        } else {
            let sink = gst::ElementFactory::make("fakesink")
                .build()
                .map_err(|e| e.to_string())?;
            playbin.set_property("video-sink", &sink);
            None
        };
        // Keep the pitch when the speed changes (no effect at normal speed).
        if let Ok(scaletempo) = gst::ElementFactory::make("scaletempo").build() {
            playbin.set_property("audio-filter", &scaletempo);
        }

        let chapters: Rc<RefCell<Vec<Chapter>>> = Rc::default();
        let rate = Rc::new(Cell::new(1.0_f64));
        let pending: Rc<Cell<Option<f64>>> = Rc::default();
        let source = playbin.clone();
        let toc = chapters.clone();
        let (speed, jump) = (rate.clone(), pending.clone());
        let on_event = Rc::new(on_event);
        let watch = playbin
            .bus()
            .ok_or("no GStreamer bus")?
            .add_watch_local(move |_, message| {
                use gst::MessageView;
                match message.view() {
                    MessageView::Eos(_) => on_event(Event::Finished),
                    MessageView::Error(err) => on_event(Event::Error(err.error().to_string())),
                    MessageView::DurationChanged(_) => {
                        if let Some(d) = source.query_duration::<gst::ClockTime>() {
                            on_event(Event::Duration(seconds(d)));
                        }
                    }
                    MessageView::StreamsSelected(_) | MessageView::StreamCollection(_) => {
                        on_event(Event::Streams)
                    }
                    MessageView::Toc(message) => {
                        let (table, _) = message.toc();
                        let found = read_toc(&table);
                        if !found.is_empty() {
                            *toc.borrow_mut() = found;
                            on_event(Event::Chapters);
                        }
                    }
                    MessageView::Tag(tag) => {
                        let tags = tag.tags();
                        if let Some(title) = tags.get::<gst::tags::Title>() {
                            on_event(Event::Title(title.get().to_owned()));
                        }
                    }
                    MessageView::StateChanged(change)
                        if change.src() == Some(source.upcast_ref()) =>
                    {
                        if change.current() == gst::State::Playing
                            || change.current() == gst::State::Paused
                        {
                            on_event(Event::State(change.current() == gst::State::Playing));
                        }
                        if change.current() == gst::State::Paused
                            && change.old() == gst::State::Ready
                        {
                            // Ready now: the pending jump, and the speed carried over
                            // from the previous title (like on streaming services).
                            let at = jump.take();
                            if at.is_some() || (speed.get() - 1.0).abs() > f64::EPSILON {
                                seek_to(&source, speed.get(), at.map(clock), false);
                            }
                            if let Some(d) = source.query_duration::<gst::ClockTime>() {
                                on_event(Event::Duration(seconds(d)));
                            }
                            on_event(Event::Streams);
                        }
                    }
                    _ => {}
                }
                glib::ControlFlow::Continue
            })
            .map_err(|e| e.to_string())?;

        let player = Rc::new(Self {
            playbin,
            paintable,
            _watch: watch,
            playing: Cell::new(false),
            rate,
            pending,
            chapters,
        });
        player.set_flag("deinterlace", true);
        Ok(player)
    }

    pub fn paintable(&self) -> Option<&gdk::Paintable> {
        self.paintable.as_ref()
    }

    /// Load a file (and optionally subtitles from a separate file) and play it.
    pub fn open(&self, path: &std::path::Path, subtitles: Option<&std::path::Path>) {
        let Ok(uri) = glib::filename_to_uri(path, None) else { return };
        self.open_uri(&uri, subtitles);
    }

    /// Load any URI playbin understands (file://, dvd://, http(s)://) and play it.
    pub fn open_uri(&self, uri: &str, subtitles: Option<&std::path::Path>) {
        // READY is enough to change the URI and keeps the sinks (GL context, audio
        // connection) open, so the next title starts faster. `stop` releases them.
        let _ = self.playbin.set_state(gst::State::Ready);
        self.chapters.borrow_mut().clear();
        self.pending.set(None);
        self.playbin.set_property("uri", uri);
        let suburi = subtitles.and_then(|s| glib::filename_to_uri(s, None).ok());
        self.playbin.set_property("suburi", suburi.as_ref().map(|u| u.as_str()));
        self.play();
    }

    pub fn uri(&self) -> Option<String> {
        self.playbin.property::<Option<String>>("uri")
    }

    pub fn play(&self) {
        let _ = self.playbin.set_state(gst::State::Playing);
        self.playing.set(true);
    }

    pub fn pause(&self) {
        let _ = self.playbin.set_state(gst::State::Paused);
        self.playing.set(false);
    }

    pub fn stop(&self) {
        let _ = self.playbin.set_state(gst::State::Null);
        self.playing.set(false);
    }

    pub fn toggle(&self) {
        if self.is_playing() {
            self.pause()
        } else {
            self.play()
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing.get()
    }

    /// Position in seconds, if a file is loaded.
    pub fn position(&self) -> Option<f64> {
        self.playbin.query_position::<gst::ClockTime>().map(seconds)
    }

    pub fn duration(&self) -> Option<f64> {
        self.playbin.query_duration::<gst::ClockTime>().map(seconds)
    }

    /// The file is loaded far enough to jump around in it.
    fn ready(&self) -> bool {
        let (_, current, _) = self.playbin.state(gst::ClockTime::ZERO);
        current >= gst::State::Paused
    }

    /// Jump to `seconds`, keeping the current speed. Right after `open` the jump
    /// waits until the file is ready.
    pub fn seek(&self, seconds: f64) {
        if self.ready() {
            seek_to(&self.playbin, self.rate.get(), Some(clock(seconds)), false);
        } else {
            self.pending.set(Some(seconds));
        }
    }

    /// Playback speed (0.25 – 4.0; 1.0 is normal). Audio keeps its pitch.
    pub fn set_rate(&self, rate: f64) {
        let rate = rate.clamp(0.25, 4.0);
        self.rate.set(rate);
        if self.ready() {
            seek_to(&self.playbin, rate, None, true);
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate.get()
    }

    /// One frame forward while paused.
    pub fn step_frame(&self) {
        if self.is_playing() {
            self.pause();
        }
        let _ = self.playbin.send_event(gst::event::Step::new(
            gst::format::Buffers::ONE,
            1.0,
            true,
            false,
        ));
    }

    /// Chapters of the current file (empty if it has none).
    pub fn chapters(&self) -> Vec<Chapter> {
        self.chapters.borrow().clone()
    }

    /// Menu navigation on DVDs (arrow keys, Enter, the disc menu).
    pub fn disc_command(&self, command: DiscCommand) {
        use gst_video::NavigationCommand as C;
        let command = match command {
            DiscCommand::Up => C::Up,
            DiscCommand::Down => C::Down,
            DiscCommand::Left => C::Left,
            DiscCommand::Right => C::Right,
            DiscCommand::Activate => C::Activate,
            DiscCommand::Menu => C::Menu1,
        };
        let event = gst_video::NavigationEvent::new_command(command);
        let _ = self.playbin.send_event(gst::event::Navigation::new(event.structure()));
    }

    /// Volume 0.0 – 1.5 (cubic, so the slider feels even; above 1.0 amplifies).
    pub fn set_volume(&self, volume: f64) {
        self.playbin
            .set_property("volume", volume.clamp(0.0, 1.5).powi(3));
    }

    pub fn volume(&self) -> f64 {
        self.playbin.property::<f64>("volume").cbrt()
    }

    pub fn set_muted(&self, muted: bool) {
        self.playbin.set_property("mute", muted);
    }

    pub fn muted(&self) -> bool {
        self.playbin.property::<bool>("mute")
    }

    /// Number of (audio, subtitle) tracks of the current file.
    pub fn tracks(&self) -> (i32, i32) {
        (
            self.playbin.property::<i32>("n-audio"),
            self.playbin.property::<i32>("n-text"),
        )
    }

    /// Language or title of a track ("audio" or "text"), for menus; `None`
    /// when the file names neither (the app shows "Track n").
    pub fn track_name(&self, kind: &str, index: i32) -> Option<String> {
        let tags = self
            .playbin
            .emit_by_name::<Option<gst::TagList>>(&format!("get-{kind}-tags"), &[&index]);
        tags.and_then(|t| {
            t.get::<gst::tags::LanguageName>()
                .map(|v| v.get().to_owned())
                .or_else(|| t.get::<gst::tags::LanguageCode>().map(|v| v.get().to_owned()))
                .or_else(|| t.get::<gst::tags::Title>().map(|v| v.get().to_owned()))
        })
    }

    pub fn current_track(&self, kind: &str) -> i32 {
        self.playbin.property::<i32>(&format!("current-{kind}"))
    }

    pub fn set_track(&self, kind: &str, index: i32) {
        self.playbin.set_property(&format!("current-{kind}"), index);
    }

    /// Show or hide subtitles (playbin's "text" flag).
    pub fn set_subtitles(&self, on: bool) {
        self.set_flag("text", on);
    }

    /// Shift subtitles against the picture (positive: later), in seconds.
    pub fn set_subtitle_delay(&self, seconds: f64) {
        self.playbin
            .set_property("text-offset", (seconds * 1e9) as i64);
    }

    /// Shift the sound against the picture (positive: later), in seconds.
    pub fn set_audio_delay(&self, seconds: f64) {
        self.playbin
            .set_property("av-offset", (seconds * 1e9) as i64);
    }

    /// Subtitle font, e.g. "Sans 24".
    pub fn set_subtitle_font(&self, font: &str) {
        self.playbin.set_property("subtitle-font-desc", font);
    }

    fn set_flag(&self, nick: &str, on: bool) {
        let flags = self.playbin.property_value("flags");
        let Some(class) = glib::FlagsClass::with_type(flags.type_()) else { return };
        let Some(builder) = class.builder_with_value(flags) else { return };
        let builder = if on { builder.set_by_nick(nick) } else { builder.unset_by_nick(nick) };
        if let Some(flags) = builder.build() {
            self.playbin.set_property_from_value("flags", &flags);
        }
    }

    /// Load subtitles from a separate file (.srt, .ass, …) for the playing
    /// file: playbin needs a restart for that, so continue at the same spot.
    pub fn set_external_subtitles(&self, path: &std::path::Path) {
        let Some(uri) = self.uri() else { return };
        let position = self.position();
        self.open_uri(&uri, Some(path));
        if let Some(at) = position {
            let playbin = self.playbin.clone();
            // Seek once the new pipeline has prerolled.
            glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
                let _ = playbin.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, clock(at));
            });
        }
    }
}

/// Change the speed at the current position (a flushing seek with a rate).
/// Seek to `at` (None: where it is now) at `rate`; `accurate` lands on the exact
/// frame instead of the nearest key frame.
fn seek_to(playbin: &gst::Element, rate: f64, at: Option<gst::ClockTime>, accurate: bool) {
    let Some(at) = at.or_else(|| playbin.query_position::<gst::ClockTime>()) else { return };
    let exact = if accurate { gst::SeekFlags::ACCURATE } else { gst::SeekFlags::KEY_UNIT };
    let _ = playbin.seek(
        rate,
        gst::SeekFlags::FLUSH | exact,
        gst::SeekType::Set,
        at,
        gst::SeekType::None,
        gst::ClockTime::NONE,
    );
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}
