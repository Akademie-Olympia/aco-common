//! A media player on top of GStreamer's playbin, shared by music and video.
//!
//! playbin plays every format the installed GStreamer plugins know (with
//! gst-libav: practically all). Video goes to `gtk4paintablesink`, whose
//! paintable a gtk::Picture (or any widget) shows; music uses no video output,
//! so cover images inside audio files never open a window.
//!
//! On top of plain playback: gapless switching to a file queued ahead
//! (`set_next`, playbin's `about-to-finish`), ReplayGain (`rgvolume`), a
//! 10-band equalizer, pitch-corrected speed (`scaletempo`), picture
//! adjustments (`videobalance`), frame stepping, snapshots, chapters from the
//! stream's table of contents, subtitle and audio delay and a switch for
//! hardware video decoders.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gtk::{gdk, glib};

/// What the player reports to its owner.
#[derive(Debug, Clone)]
pub enum Event {
    /// The current file played to its end and nothing was queued after it.
    Finished,
    /// The file queued with `set_next` started without a gap.
    Advanced,
    /// Playing or paused changed.
    State(bool),
    /// The length of the file became known.
    Duration(f64),
    /// Audio or subtitle tracks became known or changed.
    Streams,
    /// The chapters of the file became known (`chapters()`).
    Chapters,
    /// A network stream fills its buffer (percent; 100 = playing again).
    Buffering(i32),
    /// The title tag of the stream (videos, internet radio).
    Title(String),
    Error(String),
}

/// Which optional parts the player builds into its pipeline. Elements that
/// are not installed are skipped (the feature is then simply missing).
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Show video through `paintable()`; without it video is discarded.
    pub video: bool,
    /// ReplayGain (`rgvolume`, `rglimiter`), switched with `set_replaygain`.
    pub replaygain: bool,
    /// A 10-band equalizer (`equalizer-10bands`), see `set_equalizer`.
    pub equalizer: bool,
    /// Keep the pitch when the speed changes (`scaletempo`), see `set_rate`.
    pub tempo: bool,
    /// Brightness, contrast, saturation and hue (`videobalance`).
    pub balance: bool,
}

/// How ReplayGain tags change the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayGain {
    #[default]
    Off,
    /// Every track at the same loudness.
    Track,
    /// Albums keep their inner dynamics.
    Album,
}

/// Picture adjustments; the defaults leave the picture untouched.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Balance {
    /// -1 … 1
    pub brightness: f64,
    /// 0 … 2
    pub contrast: f64,
    /// 0 … 2
    pub saturation: f64,
    /// -1 … 1
    pub hue: f64,
}

impl Default for Balance {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            hue: 0.0,
        }
    }
}

/// A chapter from the stream's table of contents.
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub title: String,
    /// Start in seconds.
    pub start: f64,
}

/// Number of equalizer bands.
pub const EQ_BANDS: usize = 10;
/// Centre frequencies of `equalizer-10bands` in Hz.
pub const EQ_FREQUENCIES: [u32; EQ_BANDS] = [29, 59, 119, 237, 474, 947, 1889, 3770, 7523, 15011];
/// Gain range of a band in dB (the element allows -24 … +12).
pub const EQ_MIN_DB: f64 = -12.0;
pub const EQ_MAX_DB: f64 = 12.0;
/// Highest volume: 1.0 is 100 %, above that the signal is amplified.
pub const MAX_VOLUME: f64 = 1.5;
/// Speed range of `set_rate`.
pub const MIN_RATE: f64 = 0.25;
pub const MAX_RATE: f64 = 3.0;

const NS: f64 = 1e9;

fn seconds(time: gst::ClockTime) -> f64 {
    time.nseconds() as f64 / NS
}

fn clock(seconds: f64) -> gst::ClockTime {
    gst::ClockTime::from_nseconds((seconds.max(0.0) * NS) as u64)
}

/// The `file://` URI of a local file.
pub fn file_uri(path: &Path) -> Option<String> {
    glib::filename_to_uri(path, None).ok().map(|u| u.to_string())
}

/// Shared with playbin's streaming thread for gapless playback.
#[derive(Default)]
struct Gapless {
    /// The URI to switch to when the current one is about to finish.
    next: Mutex<Option<String>>,
    /// Set when the streaming thread used `next`; cleared at its stream start.
    switched: AtomicBool,
}

pub struct Player {
    playbin: gst::Element,
    options: Options,
    paintable: Option<gdk::Paintable>,
    watch: RefCell<Option<gst::bus::BusWatchGuard>>,
    playing: Cell<bool>,
    /// Paused by the player itself while a network stream buffers.
    buffering: Cell<bool>,
    rate: Cell<f64>,
    /// Seek here once the newly loaded file is ready (seconds).
    pending_seek: Cell<Option<f64>>,
    gapless: Arc<Gapless>,
    chapters: RefCell<Vec<Chapter>>,
    replaygain: Cell<ReplayGain>,
    /// The audio filter must be rebuilt at the next load (ReplayGain on/off).
    audio_dirty: Cell<bool>,
    rgvolume: RefCell<Option<gst::Element>>,
    equalizer: RefCell<Option<gst::Element>>,
    gains: Cell<[f64; EQ_BANDS]>,
    balance: Option<gst::Element>,
}

fn make(name: &str) -> Option<gst::Element> {
    gst::ElementFactory::make(name).build().ok()
}

/// Elements linked one after another in a bin with ghost pads.
fn chain(elements: &[gst::Element]) -> Option<gst::Element> {
    let (first, last) = (elements.first()?, elements.last()?);
    let bin = gst::Bin::new();
    bin.add_many(elements).ok()?;
    gst::Element::link_many(elements).ok()?;
    let sink = gst::GhostPad::with_target(&first.static_pad("sink")?).ok()?;
    let src = gst::GhostPad::with_target(&last.static_pad("src")?).ok()?;
    bin.add_pad(&sink).ok()?;
    bin.add_pad(&src).ok()?;
    Some(bin.upcast())
}

impl Player {
    /// A player with the parts named in `options`; with `options.video` the
    /// frames are available as `paintable()`.
    pub fn new(options: Options, on_event: impl Fn(Event) + 'static) -> Result<Rc<Self>, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|_| "GStreamer-Element playbin fehlt (gst-plugins-base)".to_owned())?;
        let paintable = if options.video {
            let sink = make("gtk4paintablesink")
                .ok_or("gtk4paintablesink fehlt (gst-plugin-gtk4)")?;
            let paintable = sink.property::<gdk::Paintable>("paintable");
            playbin.set_property("video-sink", &sink);
            Some(paintable)
        } else {
            let sink = make("fakesink").ok_or("fakesink fehlt (gstreamer)")?;
            playbin.set_property("video-sink", &sink);
            None
        };
        let balance = if options.video && options.balance {
            make("videobalance").and_then(|balance| {
                let filter = chain(&[make("videoconvert")?, balance.clone()])?;
                playbin.set_property("video-filter", &filter);
                Some(balance)
            })
        } else {
            None
        };

        let gapless = Arc::new(Gapless::default());
        let shared = gapless.clone();
        playbin.connect("about-to-finish", false, move |values| {
            // Streaming thread: only the prepared URI may be touched here.
            let playbin = values.first()?.get::<gst::Element>().ok()?;
            let next = shared.next.lock().ok()?.take();
            if let Some(uri) = next {
                playbin.set_property("uri", uri.as_str());
                playbin.set_property("suburi", None::<&str>);
                shared.switched.store(true, Ordering::SeqCst);
            }
            None
        });

        let player = Rc::new(Self {
            playbin,
            options,
            paintable,
            watch: RefCell::default(),
            playing: Cell::new(false),
            buffering: Cell::new(false),
            rate: Cell::new(1.0),
            pending_seek: Cell::new(None),
            gapless,
            chapters: RefCell::default(),
            replaygain: Cell::new(ReplayGain::Off),
            audio_dirty: Cell::new(true),
            rgvolume: RefCell::default(),
            equalizer: RefCell::default(),
            gains: Cell::new([0.0; EQ_BANDS]),
            balance,
        });
        player.build_audio_filter();

        let weak = Rc::downgrade(&player);
        let watch = player
            .playbin
            .bus()
            .ok_or("kein GStreamer-Bus")?
            .add_watch_local(move |_, message| {
                if let Some(player) = weak.upgrade() {
                    player.handle(message, &on_event);
                }
                glib::ControlFlow::Continue
            })
            .map_err(|e| e.to_string())?;
        player.watch.replace(Some(watch));
        Ok(player)
    }

    /// The audio filter: converters around ReplayGain, equalizer and tempo.
    fn build_audio_filter(&self) {
        if !self.audio_dirty.replace(false) {
            return;
        }
        let mut elements: Vec<gst::Element> = Vec::new();
        let rgvolume = (self.options.replaygain && self.replaygain.get() != ReplayGain::Off)
            .then(|| make("rgvolume"))
            .flatten();
        if let Some(rg) = &rgvolume {
            rg.set_property("album-mode", self.replaygain.get() == ReplayGain::Album);
            elements.push(rg.clone());
            elements.extend(make("rglimiter"));
        }
        let equalizer = self
            .options
            .equalizer
            .then(|| make("equalizer-10bands"))
            .flatten();
        if let Some(eq) = &equalizer {
            for (band, gain) in self.gains.get().iter().enumerate() {
                eq.set_property(&format!("band{band}"), gain);
            }
            elements.push(eq.clone());
        }
        if self.options.tempo {
            elements.extend(make("scaletempo"));
        }
        let filter = if elements.is_empty() {
            None
        } else {
            let mut all: Vec<gst::Element> = make("audioconvert").into_iter().collect();
            all.extend(elements);
            all.extend(make("audioconvert"));
            chain(&all)
        };
        self.playbin.set_property("audio-filter", filter.as_ref());
        self.rgvolume.replace(rgvolume);
        self.equalizer.replace(equalizer);
    }

    fn handle(&self, message: &gst::Message, on_event: &impl Fn(Event)) {
        use gst::MessageView;
        let from_playbin = message.src() == Some(self.playbin.upcast_ref());
        match message.view() {
            MessageView::Eos(_) => on_event(Event::Finished),
            MessageView::Error(err) => {
                self.playing.set(false);
                on_event(Event::Error(err.error().to_string()))
            }
            MessageView::DurationChanged(_) => {
                if let Some(d) = self.duration() {
                    on_event(Event::Duration(d));
                }
            }
            MessageView::StreamStart(_) => {
                if self.gapless.switched.swap(false, Ordering::SeqCst) {
                    self.chapters.borrow_mut().clear();
                    if self.rate.get() != 1.0 {
                        self.pending_seek.set(Some(0.0));
                    }
                    on_event(Event::Advanced);
                    on_event(Event::Chapters);
                }
            }
            MessageView::AsyncDone(_) => {
                if let Some(at) = self.pending_seek.take() {
                    self.seek_with(at, gst::SeekFlags::ACCURATE);
                }
            }
            MessageView::Toc(toc) => {
                let (toc, _) = toc.toc();
                let chapters = chapters_of(&toc);
                if !chapters.is_empty() && *self.chapters.borrow() != chapters {
                    self.chapters.replace(chapters);
                    on_event(Event::Chapters);
                }
            }
            MessageView::Buffering(buffering) => {
                let percent = buffering.percent();
                // Hold a network stream until its buffer is full again.
                if percent < 100 && self.playing.get() && !self.buffering.get() {
                    self.buffering.set(true);
                    let _ = self.playbin.set_state(gst::State::Paused);
                } else if percent >= 100 && self.buffering.replace(false) && self.playing.get() {
                    let _ = self.playbin.set_state(gst::State::Playing);
                }
                on_event(Event::Buffering(percent));
            }
            MessageView::Tag(tag) => {
                if let Some(title) = tag.tags().get::<gst::tags::Title>() {
                    on_event(Event::Title(title.get().to_owned()));
                }
            }
            MessageView::StreamsSelected(_) | MessageView::StreamCollection(_) => {
                on_event(Event::Streams)
            }
            MessageView::StateChanged(change) if from_playbin => {
                if !self.buffering.get()
                    && (change.current() == gst::State::Playing
                        || change.current() == gst::State::Paused)
                {
                    on_event(Event::State(change.current() == gst::State::Playing));
                }
                if change.current() == gst::State::Paused && change.old() == gst::State::Ready {
                    if let Some(d) = self.duration() {
                        on_event(Event::Duration(d));
                    }
                    on_event(Event::Streams);
                }
            }
            _ => {}
        }
    }

    pub fn paintable(&self) -> Option<&gdk::Paintable> {
        self.paintable.as_ref()
    }

    /// Load a file (and optionally subtitles from a separate file) and play it.
    pub fn open(&self, path: &Path, subtitles: Option<&Path>) {
        let Some(uri) = file_uri(path) else { return };
        let subtitles = subtitles.and_then(file_uri);
        self.load(&uri, subtitles.as_deref(), 0.0, true);
    }

    /// Load a URI (`file://`, `http(s)://`) with optional subtitles, start at
    /// `start` seconds and play or stay paused. Clears the queued next file.
    pub fn load(&self, uri: &str, subtitles: Option<&str>, start: f64, play: bool) {
        let _ = self.playbin.set_state(gst::State::Null);
        if let Ok(mut next) = self.gapless.next.lock() {
            *next = None;
        }
        self.gapless.switched.store(false, Ordering::SeqCst);
        self.buffering.set(false);
        self.chapters.borrow_mut().clear();
        self.build_audio_filter();
        self.playbin.set_property("uri", uri);
        self.playbin.set_property("suburi", subtitles);
        self.pending_seek
            .set((start > 0.0 || self.rate.get() != 1.0).then_some(start));
        if play {
            self.play();
        } else {
            self.pause();
        }
    }

    /// Load the current file again at the same spot (after a pipeline change).
    fn reload(&self, subtitles: Option<&str>) {
        let Some(uri) = self.uri() else { return };
        let subtitles = subtitles
            .map(str::to_owned)
            .or_else(|| self.playbin.property::<Option<String>>("suburi"));
        let next = self.gapless.next.lock().ok().and_then(|n| n.clone());
        let at = self.position().unwrap_or(0.0);
        self.load(&uri, subtitles.as_deref(), at, self.playing.get());
        self.set_next_uri(next.as_deref());
    }

    /// The URI that plays now.
    pub fn uri(&self) -> Option<String> {
        self.playbin
            .property::<Option<String>>("current-uri")
            .or_else(|| self.playbin.property::<Option<String>>("uri"))
    }

    /// The file to continue with, without a gap, when the current one ends
    /// (None: stop at the end with `Event::Finished`).
    pub fn set_next(&self, path: Option<&Path>) {
        self.set_next_uri(path.and_then(file_uri).as_deref());
    }

    pub fn set_next_uri(&self, uri: Option<&str>) {
        if let Ok(mut next) = self.gapless.next.lock() {
            *next = uri.map(str::to_owned);
        }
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
        self.buffering.set(false);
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

    /// Whether the stream can seek (live streams cannot).
    pub fn is_seekable(&self) -> bool {
        let mut query = gst::query::Seeking::new(gst::Format::Time);
        self.playbin.query(&mut query) && query.result().0
    }

    /// Fast seek to the nearest key frame.
    pub fn seek(&self, seconds: f64) {
        self.seek_with(seconds, gst::SeekFlags::KEY_UNIT);
    }

    /// Exact seek (A–B loop, resume, stepping back).
    pub fn seek_accurate(&self, seconds: f64) {
        self.seek_with(seconds, gst::SeekFlags::ACCURATE);
    }

    /// Every seek goes through here, so the playback speed is kept.
    fn seek_with(&self, seconds: f64, flags: gst::SeekFlags) {
        let _ = self.playbin.seek(
            self.rate.get(),
            gst::SeekFlags::FLUSH | flags,
            gst::SeekType::Set,
            Some(clock(seconds)),
            gst::SeekType::None,
            gst::ClockTime::NONE,
        );
    }

    /// Playback speed (`MIN_RATE` … `MAX_RATE`); with `Options::tempo` the
    /// pitch stays the same.
    pub fn set_rate(&self, rate: f64) {
        let rate = rate.clamp(MIN_RATE, MAX_RATE);
        if (rate - self.rate.get()).abs() < 1e-6 {
            return;
        }
        self.rate.set(rate);
        if let Some(at) = self.position() {
            self.seek_accurate(at);
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate.get()
    }

    /// Show the next or previous frame (pauses first).
    pub fn step_frame(&self, forward: bool) {
        if self.is_playing() {
            self.pause();
        }
        if forward {
            let step = gst::event::Step::new(gst::format::Buffers::ONE, 1.0, true, false);
            self.playbin.send_event(step);
        } else if let Some(at) = self.position() {
            self.seek_accurate(at - 1.0 / self.frame_rate());
        }
    }

    /// Frames per second of the current video (25 when unknown).
    pub fn frame_rate(&self) -> f64 {
        let index = self.playbin.property::<i32>("current-video").max(0);
        self.playbin
            .emit_by_name::<Option<gst::Pad>>("get-video-pad", &[&index])
            .and_then(|pad| pad.current_caps())
            .and_then(|caps| {
                let fraction = caps.structure(0)?.get::<gst::Fraction>("framerate").ok()?;
                (fraction.numer() > 0 && fraction.denom() > 0)
                    .then(|| fraction.numer() as f64 / fraction.denom() as f64)
            })
            .unwrap_or(25.0)
    }

    /// The current video frame as PNG, in its own resolution.
    pub fn snapshot_png(&self) -> Option<Vec<u8>> {
        let caps = gst::Caps::builder("image/png").build();
        let sample = self
            .playbin
            .emit_by_name::<Option<gst::Sample>>("convert-sample", &[&caps])?;
        let buffer = sample.buffer()?;
        let map = buffer.map_readable().ok()?;
        Some(map.as_slice().to_vec())
    }

    /// Chapters of the current file (empty without a table of contents).
    pub fn chapters(&self) -> Vec<Chapter> {
        self.chapters.borrow().clone()
    }

    /// Volume 0.0 – `MAX_VOLUME`, cubic over the whole range (so the slider
    /// feels even): 1.0 plays unchanged, 1.5 amplifies 3.4× (+10.6 dB).
    pub fn set_volume(&self, volume: f64) {
        self.playbin
            .set_property("volume", volume.clamp(0.0, MAX_VOLUME).powi(3));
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

    /// ReplayGain mode (needs `Options::replaygain`). Switching it on or off
    /// rebuilds the audio path, so the current file continues from its spot.
    pub fn set_replaygain(&self, mode: ReplayGain) {
        let old = self.replaygain.replace(mode);
        if !self.options.replaygain || old == mode {
            return;
        }
        if (old == ReplayGain::Off) != (mode == ReplayGain::Off) {
            self.audio_dirty.set(true);
            if self.uri().is_some() && self.position().is_some() {
                self.reload(None);
            }
        } else if let Some(rg) = self.rgvolume.borrow().as_ref() {
            rg.set_property("album-mode", mode == ReplayGain::Album);
        }
    }

    /// Equalizer gains in dB per band (`EQ_FREQUENCIES`); None switches it off.
    pub fn set_equalizer(&self, gains: Option<[f64; EQ_BANDS]>) {
        let gains = gains.unwrap_or([0.0; EQ_BANDS]);
        self.gains.set(gains);
        if let Some(eq) = self.equalizer.borrow().as_ref() {
            for (band, gain) in gains.iter().enumerate() {
                eq.set_property(&format!("band{band}"), gain.clamp(EQ_MIN_DB, EQ_MAX_DB));
            }
        }
    }

    /// Picture adjustments (needs `Options::balance`).
    pub fn set_balance(&self, balance: Balance) {
        if let Some(element) = &self.balance {
            element.set_property("brightness", balance.brightness.clamp(-1.0, 1.0));
            element.set_property("contrast", balance.contrast.clamp(0.0, 2.0));
            element.set_property("saturation", balance.saturation.clamp(0.0, 2.0));
            element.set_property("hue", balance.hue.clamp(-1.0, 1.0));
        }
    }

    pub fn has_balance(&self) -> bool {
        self.balance.is_some()
    }

    /// Subtitles later (positive seconds) or earlier than the picture.
    pub fn set_subtitle_delay(&self, seconds: f64) {
        self.playbin
            .set_property("text-offset", (-seconds * NS) as i64);
    }

    /// Sound later (positive seconds) or earlier than the picture.
    pub fn set_audio_delay(&self, seconds: f64) {
        self.playbin.set_property("av-offset", (-seconds * NS) as i64);
    }

    /// Font of text subtitles as a Pango description ("Sans Bold 24").
    /// ASS/SSA subtitles bring their own styles and ignore it.
    pub fn set_subtitle_font(&self, description: &str) {
        self.playbin
            .set_property("subtitle-font-desc", description);
    }

    /// Number of (audio, subtitle) tracks of the current file.
    pub fn tracks(&self) -> (i32, i32) {
        (
            self.playbin.property::<i32>("n-audio"),
            self.playbin.property::<i32>("n-text"),
        )
    }

    /// Language or title of a track ("audio" or "text"), for menus.
    pub fn track_name(&self, kind: &str, index: i32) -> String {
        let tags = self
            .playbin
            .emit_by_name::<Option<gst::TagList>>(&format!("get-{kind}-tags"), &[&index]);
        tags.and_then(|t| {
            t.get::<gst::tags::LanguageName>()
                .map(|v| v.get().to_owned())
                .or_else(|| {
                    t.get::<gst::tags::LanguageCode>()
                        .map(|v| v.get().to_owned())
                })
                .or_else(|| t.get::<gst::tags::Title>().map(|v| v.get().to_owned()))
        })
        .unwrap_or_else(|| format!("Spur {}", index + 1))
    }

    pub fn current_track(&self, kind: &str) -> i32 {
        self.playbin.property::<i32>(&format!("current-{kind}"))
    }

    pub fn set_track(&self, kind: &str, index: i32) {
        self.playbin.set_property(&format!("current-{kind}"), index);
    }

    /// Show or hide subtitles (playbin's "text" flag).
    pub fn set_subtitles(&self, on: bool) {
        let flags = self.playbin.property_value("flags");
        let Some(class) = glib::FlagsClass::with_type(flags.type_()) else { return };
        let Some(builder) = class.builder_with_value(flags) else { return };
        let builder = if on {
            builder.set_by_nick("text")
        } else {
            builder.unset_by_nick("text")
        };
        if let Some(flags) = builder.build() {
            self.playbin.set_property_from_value("flags", &flags);
        }
    }

    /// Load subtitles from a separate file (.srt, .ass, …) for the playing
    /// file: playbin needs a restart for that, so continue at the same spot.
    pub fn set_external_subtitles(&self, path: &Path) {
        if let Some(uri) = file_uri(path) {
            self.reload(Some(&uri));
        }
    }

    /// The video decoder in use, as (element name, is hardware).
    pub fn video_decoder(&self) -> Option<(String, bool)> {
        let bin = self.playbin.downcast_ref::<gst::Bin>()?;
        bin.iterate_recurse().into_iter().flatten().find_map(|element| {
            let factory = element.factory()?;
            let klass = factory.metadata(gst::ELEMENT_METADATA_KLASS)?;
            (klass.contains("Decoder") && klass.contains("Video"))
                .then(|| (factory.name().to_string(), klass.contains("Hardware")))
        })
    }
}

/// Prefer hardware video decoders (VA-API, NVDEC, V4L2) or never use them.
/// Applies to files opened afterwards.
pub fn set_hardware_decoding(on: bool) {
    if gst::init().is_err() {
        return;
    }
    let registry = gst::Registry::get();
    for feature in registry.features(gst::ElementFactory::static_type()) {
        let Ok(factory) = feature.downcast::<gst::ElementFactory>() else { continue };
        let klass = factory
            .metadata(gst::ELEMENT_METADATA_KLASS)
            .unwrap_or_default();
        if klass.contains("Decoder") && klass.contains("Video") && klass.contains("Hardware") {
            factory.set_rank(if on {
                gst::Rank::PRIMARY + 1
            } else {
                gst::Rank::NONE
            });
        }
    }
}

/// Whether any hardware video decoder is installed and usable.
pub fn has_hardware_decoders() -> bool {
    if gst::init().is_err() {
        return false;
    }
    gst::Registry::get()
        .features(gst::ElementFactory::static_type())
        .into_iter()
        .filter_map(|f| f.downcast::<gst::ElementFactory>().ok())
        .any(|f| {
            f.metadata(gst::ELEMENT_METADATA_KLASS)
                .is_some_and(|k| k.contains("Decoder") && k.contains("Video") && k.contains("Hardware"))
        })
}

/// Every chapter of a table of contents (editions are flattened), by start.
fn chapters_of(toc: &gst::TocRef) -> Vec<Chapter> {
    fn walk(entries: Vec<gst::TocEntry>, out: &mut Vec<Chapter>) {
        for entry in entries {
            if entry.entry_type() == gst::TocEntryType::Chapter {
                if let Some((start, _)) = entry.start_stop_times() {
                    let title = entry
                        .tags()
                        .and_then(|t| t.get::<gst::tags::Title>().map(|v| v.get().to_owned()))
                        .unwrap_or_default();
                    out.push(Chapter {
                        title,
                        start: start.max(0) as f64 / NS,
                    });
                }
            }
            walk(entry.sub_entries(), out);
        }
    }
    let mut chapters = Vec::new();
    walk(toc.entries(), &mut chapters);
    chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
    chapters
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}

/// A weak handle for callbacks that must not keep the player alive.
pub fn downgrade(player: &Rc<Player>) -> Weak<Player> {
    Rc::downgrade(player)
}
