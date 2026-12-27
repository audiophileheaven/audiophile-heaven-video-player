// SPDX-License-Identifier: MPL-2.0
//! The system media transport controls: the media keys, the volume flyout's player, the lock screen.
//!
//! They belong to a window, here a hidden one. Windows names the app by its id: [`crate::process::identify`]. Volume, full
//! screen, "raise" and "quit" don't exist there.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    AutoRepeatModeChangeRequestedEventArgs, MediaPlaybackAutoRepeatMode, MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    PlaybackRateChangeRequestedEventArgs, ShuffleEnabledChangeRequestedEventArgs, SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs, SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::StorageFile;
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::System::WinRT::{ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{HSTRING, Ref, factory};

use super::window::{self, Window};
use crate::Result;
use crate::media::{About, Calls, Change, Command, Kept, Msg, Repeat, Status};

/// Windows doesn't run the clock by itself: it wants the place every five seconds at least.
const AGAIN: Duration = Duration::from_secs(4);

struct App {
    about: About,
    calls: Calls,
    kept: Mutex<Kept>,
}

impl App {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask(&self, c: Command) {
        (self.calls.command)(c);
    }
}

pub fn start(about: About, calls: Calls, rx: Receiver<Msg>) -> Result<JoinHandle<()>> {
    let run = move || {
        // SAFETY: this thread's own set-up, undone at its end.
        let ready = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let app = Arc::new(App { about, calls, kept: Mutex::new(Kept::new()) });
        match ready.clone().map_err(Into::into).and_then(|()| Panel::new(&app)) {
            Ok(p) => p.run(&rx),
            // (the thread ends: `Controls::is_here`)
            Err(e) => eprintln!("media controls: none here ({e})"),
        }
        if ready.is_ok() {
            // SAFETY: as above; all that was made of it is gone.
            unsafe { RoUninitialize() };
        }
    };
    Ok(std::thread::Builder::new().name("media".into()).spawn(run)?)
}

struct Panel {
    c: SystemMediaTransportControls,
    app: Arc<App>,
    _window: Window,
}

impl Panel {
    fn new(app: &Arc<App>) -> Result<Panel> {
        let window = window::open("ah-media", Box::new(|_, _, _| None))?;
        let make = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: a window of this process that lives as long as the controls.
        let c: SystemMediaTransportControls = unsafe { make.GetForWindow(window.hwnd()) }?;
        let p = Panel { c, app: app.clone(), _window: window };
        p.keys()?;
        // (the rest came with later versions of Windows: without it the keys still work)
        let _ = p.more();
        p.c.SetIsEnabled(true)?;
        p.c.SetIsStopEnabled(true)?;
        Ok(p)
    }

    /// The media keys and the panel's buttons. They come on threads of Windows'.
    fn keys(&self) -> windows::core::Result<()> {
        let app = self.app.clone();
        self.c.ButtonPressed(&TypedEventHandler::new(move |_, e: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
            if let Some(c) = command(e.ok()?.Button()?) {
                app.ask(c);
            }
            Ok(())
        }))?;
        Ok(())
    }

    /// The panel's other requests.
    fn more(&self) -> windows::core::Result<()> {
        let app = self.app.clone();
        self.c.PlaybackPositionChangeRequested(&TypedEventHandler::new(move |_, e: Ref<PlaybackPositionChangeRequestedEventArgs>| {
            let to = e.ok()?.RequestedPlaybackPosition()?.Duration / 10;
            let id = app.kept().state.track.as_ref().map(|t| t.id);
            if let (Some(id), Ok(us)) = (id, u64::try_from(to)) {
                app.ask(Command::SeekTo(id, us));
            }
            Ok(())
        }))?;
        let app = self.app.clone();
        self.c.ShuffleEnabledChangeRequested(&TypedEventHandler::new(move |_, e: Ref<ShuffleEnabledChangeRequestedEventArgs>| {
            app.ask(Command::Shuffle(e.ok()?.RequestedShuffleEnabled()?));
            Ok(())
        }))?;
        let app = self.app.clone();
        self.c.AutoRepeatModeChangeRequested(&TypedEventHandler::new(move |_, e: Ref<AutoRepeatModeChangeRequestedEventArgs>| {
            app.ask(Command::Repeat(match e.ok()?.RequestedAutoRepeatMode()? {
                MediaPlaybackAutoRepeatMode::List => Repeat::List,
                MediaPlaybackAutoRepeatMode::Track => Repeat::One,
                _ => Repeat::Off,
            }));
            Ok(())
        }))?;
        let app = self.app.clone();
        self.c.PlaybackRateChangeRequested(&TypedEventHandler::new(move |_, e: Ref<PlaybackRateChangeRequestedEventArgs>| {
            let (v, (least, most)) = (e.ok()?.RequestedPlaybackRate()?, app.about.rates);
            if v.is_finite() && most > least {
                app.ask(Command::Rate(v.clamp(least, most)));
            }
            Ok(())
        }))?;
        Ok(())
    }

    fn run(&self, rx: &Receiver<Msg>) {
        loop {
            let moving = self.app.kept().place.running;
            let m = if moving { rx.recv_timeout(AGAIN) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
            let _ = match m {
                Ok(m) => match Kept::take(&self.app.kept, &self.app.calls, m) {
                    Change::State { new_track, .. } => self.show(new_track).and_then(|()| self.timeline()),
                    Change::Jumped(_) | Change::Nothing => self.timeline(),
                },
                Err(RecvTimeoutError::Timeout) => self.timeline(),
                Err(RecvTimeoutError::Disconnected) => break,
            };
        }
        let _ = self.c.SetIsEnabled(false);
    }

    fn show(&self, new_track: bool) -> windows::core::Result<()> {
        let (s, art) = {
            let k = self.app.kept();
            (k.state.clone(), k.art.clone())
        };
        self.c.SetIsPlayEnabled(s.can.play)?;
        self.c.SetIsPauseEnabled(s.can.pause)?;
        self.c.SetIsNextEnabled(s.can.next)?;
        self.c.SetIsPreviousEnabled(s.can.previous)?;
        let _ = self.c.SetShuffleEnabled(s.shuffle);
        let _ = self.c.SetAutoRepeatMode(match s.repeat {
            Repeat::Off => MediaPlaybackAutoRepeatMode::None,
            Repeat::List => MediaPlaybackAutoRepeatMode::List,
            Repeat::One => MediaPlaybackAutoRepeatMode::Track,
        });
        let _ = self.c.SetPlaybackRate(s.rate);
        if new_track {
            let d = self.c.DisplayUpdater()?;
            // (what the last song had and this one has not)
            let _ = d.ClearAll();
            if let Some(t) = &s.track {
                d.SetType(MediaPlaybackType::Music)?;
                let m = d.MusicProperties()?;
                m.SetTitle(&HSTRING::from(&t.title))?;
                m.SetArtist(&HSTRING::from(t.artists.join(", ")))?;
                m.SetAlbumTitle(&HSTRING::from(&t.album))?;
                m.SetAlbumArtist(&HSTRING::from(t.album_artists.join(", ")))?;
                m.SetTrackNumber(t.number.unwrap_or(0))?;
                if let Some(g) = &t.genre {
                    m.Genres()?.Append(&HSTRING::from(g))?;
                }
                // (a song without its picture is still shown)
                if let Some(a) = &art
                    && let Ok(f) = StorageFile::GetFileFromPathAsync(&HSTRING::from(a.as_path())).and_then(|f| f.join())
                    && let Ok(p) = RandomAccessStreamReference::CreateFromFile(&f)
                {
                    let _ = d.SetThumbnail(&p);
                }
            }
            d.Update()?;
        }
        self.c.SetPlaybackStatus(match (s.status, &s.track) {
            (_, None) => MediaPlaybackStatus::Closed,
            (Status::Playing, _) => MediaPlaybackStatus::Playing,
            (Status::Paused, _) => MediaPlaybackStatus::Paused,
            (Status::Stopped, _) => MediaPlaybackStatus::Stopped,
        })
    }

    fn timeline(&self) -> windows::core::Result<()> {
        let (now, end, seek) = {
            let k = self.app.kept();
            (k.now(), k.state.track.as_ref().map_or(0, |t| t.length_ms), k.state.can.seek)
        };
        // (in tenths of a microsecond)
        let span = |us: u64| TimeSpan { Duration: (us * 10) as i64 };
        let t = SystemMediaTransportControlsTimelineProperties::new()?;
        let now = span(now.as_micros() as u64);
        t.SetStartTime(span(0))?;
        t.SetEndTime(span(end * 1000))?;
        t.SetPosition(now)?;
        // (what lies between these two can be sought in)
        t.SetMinSeekTime(if seek { span(0) } else { now })?;
        t.SetMaxSeekTime(if seek { span(end * 1000) } else { now })?;
        self.c.UpdateTimelineProperties(&t)
    }
}

fn command(b: SystemMediaTransportControlsButton) -> Option<Command> {
    use SystemMediaTransportControlsButton as B;
    Some(match b {
        B::Play => Command::Play,
        B::Pause => Command::Pause,
        B::Stop => Command::Stop,
        B::Next => Command::Next,
        B::Previous => Command::Previous,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Can, Controls, State, Track};
    use crate::testing::Folder;
    use std::sync::mpsc::channel;

    const ABOUT: About = About { name: "AH Test", id: "ah_test", desktop_entry: "com.audiophile_heaven.Test", media_types: &[], rates: (1.0, 1.0) };

    fn song(d: &Folder) -> State {
        let track = Track { id: 41, title: "Time".into(), artists: vec!["Pink Floyd".into()], length_ms: 413_000, art: vec![d.file("cover.jpg", "")], ..Default::default() };
        State { status: Status::Playing, track: Some(track), can: Can { play: true, pause: true, next: true, previous: true, seek: true }, ..Default::default() }
    }

    /// What Windows has of it afterwards; that a media key arrives is for a real PC.
    #[test]
    fn the_controls_have_what_plays() {
        let d = Folder::new();
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.unwrap();
        let app = Arc::new(App { about: ABOUT, calls: Calls::new(|_| {}), kept: Mutex::new(Kept::new()) });
        let real = crate::testing::not_under_wine("the system media transport controls");
        let p = match Panel::new(&app) {
            Ok(p) => p,
            Err(e) => {
                assert!(!real, "{e}");
                eprintln!("(Wine: {e})");
                return;
            }
        };
        Kept::take(&app.kept, &app.calls, Msg::State(Box::new(song(&d))));
        Kept::take(&app.kept, &app.calls, Msg::Clock { ms: 10_000, running: true, seeked: false });
        let shown = [p.show(true), p.timeline()];
        // (Wine has some of it)
        let ok = |what: &str, is: bool| if real { assert!(is, "{what}: {shown:?}") } else { eprintln!("(Wine: {what}: {is})") };
        ok("shown", shown.iter().all(|r| r.is_ok()));
        ok("the title", p.c.DisplayUpdater().and_then(|u| u.MusicProperties()?.Title()).is_ok_and(|t| t == "Time"));
        ok("the picture", p.c.DisplayUpdater().and_then(|u| u.Thumbnail()).is_ok());
        ok("next", p.c.IsNextEnabled().unwrap_or(false));
        ok("playing", p.c.PlaybackStatus().is_ok_and(|s| s == MediaPlaybackStatus::Playing));
    }

    #[test]
    fn nothing_waits_for_it() {
        let d = Folder::new();
        let (tx, rx) = channel();
        let mut c = Controls::start(ABOUT, Calls::new(move |c| tx.send(c).unwrap())).unwrap();
        c.update(&song(&d));
        c.clock(1000, true);
        c.close();
        assert!(rx.try_recv().is_err());
        assert_eq!(command(SystemMediaTransportControlsButton::Next), Some(Command::Next));
        assert_eq!(command(SystemMediaTransportControlsButton::Record), None);
    }
}
