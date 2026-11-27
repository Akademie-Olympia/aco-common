//! A small media player on top of GStreamer's playbin, shared by music and video.
//!
//! playbin plays every format the installed GStreamer plugins know (with
//! gst-libav: practically all). Video goes to `gtk4paintablesink`, whose
//! paintable a gtk::Picture shows; music uses no video output, so cover
//! images inside audio files never open a window.

use std::cell::RefCell;
use std::rc::Rc;

use gst::prelude::*;
use gtk::{gdk, glib};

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
    Error(String),
}

pub struct Player {
    playbin: gst::Element,
    paintable: Option<gdk::Paintable>,
    _watch: gst::bus::BusWatchGuard,
    playing: RefCell<bool>,
}

impl Player {
    /// A player; with `video` the frames are available as `paintable()`.
    pub fn new(video: bool, on_event: impl Fn(Event) + 'static) -> Result<Rc<Self>, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|_| "GStreamer-Element playbin fehlt (gst-plugins-base)".to_owned())?;
        let paintable = if video {
            let sink = gst::ElementFactory::make("gtk4paintablesink")
                .build()
                .map_err(|_| "gtk4paintablesink fehlt (gst-plugin-gtk4)".to_owned())?;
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

        let source = playbin.clone();
        let on_event = Rc::new(on_event);
        let watch = playbin
            .bus()
            .ok_or("kein GStreamer-Bus")?
            .add_watch_local(move |_, message| {
                use gst::MessageView;
                match message.view() {
                    MessageView::Eos(_) => on_event(Event::Finished),
                    MessageView::Error(err) => on_event(Event::Error(err.error().to_string())),
                    MessageView::DurationChanged(_) => {
                        if let Some(d) = source.query_duration::<gst::ClockTime>() {
                            on_event(Event::Duration(d.nseconds() as f64 / 1e9));
                        }
                    }
                    MessageView::StreamsSelected(_) | MessageView::StreamCollection(_) => {
                        on_event(Event::Streams)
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
                            if let Some(d) = source.query_duration::<gst::ClockTime>() {
                                on_event(Event::Duration(d.nseconds() as f64 / 1e9));
                            }
                            on_event(Event::Streams);
                        }
                    }
                    _ => {}
                }
                glib::ControlFlow::Continue
            })
            .map_err(|e| e.to_string())?;

        Ok(Rc::new(Self {
            playbin,
            paintable,
            _watch: watch,
            playing: RefCell::new(false),
        }))
    }

    pub fn paintable(&self) -> Option<&gdk::Paintable> {
        self.paintable.as_ref()
    }

    /// Load a file (and optionally subtitles from a separate file) and play it.
    pub fn open(&self, path: &std::path::Path, subtitles: Option<&std::path::Path>) {
        let _ = self.playbin.set_state(gst::State::Null);
        let Ok(uri) = glib::filename_to_uri(path, None) else { return };
        self.playbin.set_property("uri", uri.as_str());
        let suburi = subtitles.and_then(|s| glib::filename_to_uri(s, None).ok());
        self.playbin.set_property("suburi", suburi.as_ref().map(|u| u.as_str()));
        self.play();
    }

    pub fn play(&self) {
        let _ = self.playbin.set_state(gst::State::Playing);
        *self.playing.borrow_mut() = true;
    }

    pub fn pause(&self) {
        let _ = self.playbin.set_state(gst::State::Paused);
        *self.playing.borrow_mut() = false;
    }

    pub fn stop(&self) {
        let _ = self.playbin.set_state(gst::State::Null);
        *self.playing.borrow_mut() = false;
    }

    pub fn toggle(&self) {
        if self.is_playing() {
            self.pause()
        } else {
            self.play()
        }
    }

    pub fn is_playing(&self) -> bool {
        *self.playing.borrow()
    }

    /// Position in seconds, if a file is loaded.
    pub fn position(&self) -> Option<f64> {
        self.playbin
            .query_position::<gst::ClockTime>()
            .map(|p| p.nseconds() as f64 / 1e9)
    }

    pub fn duration(&self) -> Option<f64> {
        self.playbin
            .query_duration::<gst::ClockTime>()
            .map(|d| d.nseconds() as f64 / 1e9)
    }

    pub fn seek(&self, seconds: f64) {
        let target = gst::ClockTime::from_nseconds((seconds.max(0.0) * 1e9) as u64);
        let _ = self
            .playbin
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target);
    }

    /// Volume 0.0 – 1.0 (cubic, so the slider feels even).
    pub fn set_volume(&self, volume: f64) {
        self.playbin
            .set_property("volume", volume.clamp(0.0, 1.0).powi(3));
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
        let class = glib::FlagsClass::with_type(flags.type_()).expect("playbin flags");
        let builder = class.builder_with_value(flags).expect("flags value");
        let flags = if on {
            builder.set_by_nick("text")
        } else {
            builder.unset_by_nick("text")
        }
        .build()
        .expect("flags");
        self.playbin.set_property_from_value("flags", &flags);
    }

    /// Load subtitles from a separate file (.srt, .ass, …) for the playing
    /// file: playbin needs a restart for that, so continue at the same spot.
    pub fn set_external_subtitles(&self, path: &std::path::Path) {
        let Some(uri) = self.playbin.property::<Option<String>>("uri") else { return };
        let Ok((file, _)) = glib::filename_from_uri(&uri) else { return };
        let position = self.position();
        self.open(&file, Some(path));
        if let Some(at) = position {
            let playbin = self.playbin.clone();
            // Seek once the new pipeline has prerolled.
            glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
                let target = gst::ClockTime::from_nseconds((at * 1e9) as u64);
                let _ = playbin.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target);
            });
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}
