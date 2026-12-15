//! Read-only session-bus integration. A slow or disappearing player never
//! blocks drawing or PipeWire's buffer callback.
use anyhow::{Context, Result};
use gio::{DBusCallFlags, DBusConnection};
use glib::{VariantDict, variant::ToVariant};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub player: String,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art: String,
    pub length_ms: u32,
}

impl Track {
    pub fn same_song(&self, other: &Self) -> bool {
        self.player == other.player
            && self.id == other.id
            && self.title == other.title
            && self.artist == other.artist
            && self.album == other.album
    }
}

#[derive(Clone, Debug)]
pub struct Playback {
    pub track: Track,
    pub playing: bool,
    position_ms: u32,
    sampled_at: Instant,
    rate: f64,
}

impl Playback {
    pub fn position(&self) -> u32 {
        let elapsed = if self.playing {
            self.sampled_at.elapsed().as_secs_f64() * 1000. * self.rate
        } else {
            0.
        };
        let pos = self.position_ms.saturating_add(elapsed as u32);
        if self.track.length_ms == 0 {
            pos
        } else {
            pos.min(self.track.length_ms)
        }
    }
}

fn string(dict: &VariantDict, key: &str) -> String {
    dict.lookup_value(key, None)
        .and_then(|v| v.str().map(|s| s.trim().chars().take(4096).collect()))
        .unwrap_or_default()
}

fn milliseconds(dict: &VariantDict, key: &str) -> u32 {
    let us = dict.lookup::<i64>(key).ok().flatten().unwrap_or_default();
    (us / 1000).clamp(0, u32::MAX as i64) as u32
}

// Some browsers supply only xesam:url. Use just the video identifier on
// known hosts. Never forward a query string, account, playlist or fragment.
// The artwork worker still requires an explicit --online-art for HTTPS.
fn youtube_cover(url: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    let path = path.split('#').next()?;
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let id = match host {
        "youtu.be" => path,
        "www.youtube.com" | "youtube.com" | "music.youtube.com" | "m.youtube.com" => {
            if path == "watch" {
                query.split('&').find_map(|pair| pair.strip_prefix("v="))?
            } else {
                path.strip_prefix("shorts/")
                    .or_else(|| path.strip_prefix("live/"))?
            }
        }
        _ => return None,
    };
    (id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'))
    .then(|| format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"))
}

fn cover_url(meta: &VariantDict) -> String {
    let url = string(meta, "mpris:artUrl");
    if url.is_empty() {
        youtube_cover(&string(meta, "xesam:url")).unwrap_or_default()
    } else {
        url
    }
}

fn read_player(bus: &DBusConnection, name: &str) -> Result<Option<Playback>> {
    let reply = bus.call_sync(
        Some(name),
        PATH,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        Some(&(PLAYER,).to_variant()),
        Some(glib::VariantTy::new("(a{sv})")?),
        DBusCallFlags::NO_AUTO_START,
        350,
        gio::Cancellable::NONE,
    )?;
    let props = VariantDict::new(Some(&reply.child_value(0)));
    let status = string(&props, "PlaybackStatus");
    if status != "Playing" && status != "Paused" {
        return Ok(None);
    }
    let meta = props.lookup_value("Metadata", Some(glib::VariantTy::VARDICT));
    let meta = VariantDict::new(meta.as_ref());
    let artist = meta
        .lookup::<Vec<String>>("xesam:artist")
        .ok()
        .flatten()
        .map(|artists| artists.join(", ").chars().take(1024).collect())
        .unwrap_or_else(|| string(&meta, "xesam:artist"));
    let track = Track {
        player: name.trim_start_matches(PREFIX).to_string(),
        id: string(&meta, "mpris:trackid"),
        title: string(&meta, "xesam:title"),
        artist,
        album: string(&meta, "xesam:album"),
        art: cover_url(&meta),
        length_ms: milliseconds(&meta, "mpris:length"),
    };
    Ok(Some(Playback {
        track,
        playing: status == "Playing",
        position_ms: milliseconds(&props, "Position"),
        sampled_at: Instant::now(),
        rate: props.lookup::<f64>("Rate").ok().flatten().unwrap_or(1.0),
    }))
}

fn matches_player(name: &str, filter: Option<&str>) -> bool {
    let Some(suffix) = name.strip_prefix(PREFIX) else {
        return false;
    };
    if let Some(filter) = filter {
        let short = filter.strip_prefix(PREFIX).unwrap_or(filter);
        suffix.eq_ignore_ascii_case(short)
            || suffix
                .split('.')
                .next()
                .is_some_and(|id| id.eq_ignore_ascii_case(short))
    } else {
        true
    }
}

fn current(bus: &DBusConnection, filter: Option<&str>, previous: &str) -> Result<Option<Playback>> {
    let names = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        None,
        Some(glib::VariantTy::new("(as)")?),
        DBusCallFlags::NO_AUTO_START,
        500,
        gio::Cancellable::NONE,
    )?;
    let mut names = names.child_get::<Vec<String>>(0);
    names.retain(|name| matches_player(name, filter));
    names.sort_by_key(|name| {
        let suffix = name.trim_start_matches(PREFIX);
        (
            suffix != previous,
            suffix == "playerctld",
            suffix.to_owned(),
        )
    });
    let mut paused = None;
    for name in names {
        if let Ok(Some(state)) = read_player(bus, &name) {
            if state.playing {
                return Ok(Some(state));
            }
            if paused.is_none() {
                paused = Some(state);
            }
        }
    }
    Ok(paused)
}

pub struct Watcher {
    rx: mpsc::Receiver<Option<Playback>>,
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<()>,
}

impl Watcher {
    pub fn start(filter: Option<String>) -> Result<Self> {
        // Bound pending snapshots while the window is minimized.
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = thread::Builder::new().name("mpris".into()).spawn(move || {
            let mut reported = false;
            while !done.load(Ordering::Relaxed) {
                let result = observe(&done, &tx, filter.as_deref());
                if !reported && let Err(error) = result {
                    eprintln!("MPRIS unavailable ({error:#}). Audio visualization continues.");
                    reported = true;
                }
                if done.load(Ordering::Relaxed) {
                    break;
                }
                let _ = tx.send(None);
                thread::park_timeout(Duration::from_secs(3));
            }
        })?;
        Ok(Self { rx, stop, worker })
    }

    pub fn poll(&self) -> Option<Option<Playback>> {
        self.rx.try_iter().last()
    }
}

fn observe(
    done: &AtomicBool,
    tx: &mpsc::SyncSender<Option<Playback>>,
    filter: Option<&str>,
) -> Result<()> {
    let address = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .context("session bus address")?;
    let bus = DBusConnection::for_address_sync(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )?;
    bus.set_exit_on_close(false);
    let mut previous = String::new();
    while !done.load(Ordering::Relaxed) {
        let playback = current(&bus, filter, &previous)?;
        if let Some(p) = &playback {
            previous.clone_from(&p.track.player);
        }
        if tx.send(playback).is_err() {
            break;
        }
        thread::park_timeout(Duration::from_millis(500));
    }
    Ok(())
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.thread().unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::{DBusConnectionFlags, DBusNodeInfo, SimpleIOStream};
    use std::os::fd::IntoRawFd;
    fn io(input: std::io::PipeReader, output: std::io::PipeWriter) -> SimpleIOStream {
        use glib::translate::from_glib_full;
        unsafe extern "C" {
            fn g_unix_input_stream_new(fd: i32, close: i32) -> *mut gio::ffi::GInputStream;
            fn g_unix_output_stream_new(fd: i32, close: i32) -> *mut gio::ffi::GOutputStream;
        }
        // GIO takes ownership of both descriptors.
        let (reader, writer): (gio::InputStream, gio::OutputStream) = unsafe {
            (
                from_glib_full(g_unix_input_stream_new(input.into_raw_fd(), 1)),
                from_glib_full(g_unix_output_stream_new(output.into_raw_fd(), 1)),
            )
        };
        SimpleIOStream::new(&reader, &writer)
    }

    #[test]
    fn filter_handles_instances_and_full_names() {
        let name = "org.mpris.MediaPlayer2.vlc.instance42";
        assert!(matches_player(name, Some("vlc")));
        assert!(matches_player(name, Some(name)));
        assert!(!matches_player(name, Some("vl")));
        assert!(!matches_player("org.example.Other", None));
    }

    #[test]
    fn uses_supplied_cover_before_a_video_thumbnail() {
        let meta = VariantDict::new(None);
        let id = "A-bcD_eFg09";
        for url in [
            format!("https://www.youtube.com/watch?list=test&v={id}&t=2s"),
            format!("https://music.youtube.com/watch?v={id}#fragment"),
            format!("https://youtu.be/{id}?t=23"),
            format!("https://youtube.com/shorts/{id}"),
        ] {
            meta.insert("xesam:url", url);
            assert_eq!(
                cover_url(&meta),
                format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
            );
        }
        meta.insert("mpris:artUrl", "file:///tmp/cover.jpg");
        assert_eq!(cover_url(&meta), "file:///tmp/cover.jpg");
        assert!(youtube_cover("https://youtube.com.example.org/watch?v=A-bcD_eFg09").is_none());
        assert!(youtube_cover("https://youtu.be/not-an-id").is_none());
    }

    #[test]
    fn reads_metadata_over_dbus() {
        // GDBus peer transport exercises the actual GetAll wire format
        // without needing a running desktop session.
        let (a_in, b_out) = std::io::pipe().unwrap();
        let (b_in, a_out) = std::io::pipe().unwrap();
        let server = thread::spawn(move || {
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    let stream = io(a_in, a_out);
                    let conn = DBusConnection::new_sync(
                        &stream,
                        Some(&gio::dbus_generate_guid()),
                        DBusConnectionFlags::AUTHENTICATION_SERVER
                            | DBusConnectionFlags::AUTHENTICATION_ALLOW_ANONYMOUS
                            | DBusConnectionFlags::DELAY_MESSAGE_PROCESSING,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                    let info = DBusNodeInfo::for_xml(
                        r#"<node>
                    <interface name="org.mpris.MediaPlayer2.Player">
                    <property type="s" name="PlaybackStatus" access="read"/>
                    <property type="x" name="Position" access="read"/>
                    <property type="a{sv}" name="Metadata" access="read"/>
                    </interface></node>"#,
                    )
                    .unwrap()
                    .lookup_interface(PLAYER)
                    .unwrap();
                    let _reg = conn
                        .register_object(PATH, &info)
                        .property(|_, _, _, _, property| match property {
                            "PlaybackStatus" => "Playing".to_variant(),
                            "Position" => 1_500_000i64.to_variant(),
                            "Metadata" => {
                                let meta = VariantDict::new(None);
                                meta.insert("xesam:title", "Test Track");
                                meta.insert("xesam:artist", vec!["Alpha", "Beta"]);
                                meta.insert("xesam:album", "Session");
                                meta.insert("mpris:length", 55_000_000i64);
                                meta.insert("mpris:artUrl", "file:///tmp/cover.jpg");
                                meta.end()
                            }
                            _ => unreachable!(),
                        })
                        .build()
                        .unwrap();
                    conn.start_message_processing();
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while !conn.is_closed() && Instant::now() < deadline {
                        context.iteration(false);
                        thread::sleep(Duration::from_millis(1));
                    }
                })
                .unwrap()
        });
        let stream = io(b_in, b_out);
        let conn = DBusConnection::new_sync(
            &stream,
            None,
            DBusConnectionFlags::AUTHENTICATION_CLIENT,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap();
        let playback = read_player(&conn, "org.mpris.MediaPlayer2.test")
            .unwrap()
            .unwrap();
        assert_eq!(playback.track.title, "Test Track");
        assert_eq!(playback.track.artist, "Alpha, Beta");
        assert_eq!(playback.track.album, "Session");
        assert_eq!(playback.track.length_ms, 55_000);
        assert_eq!(playback.track.art, "file:///tmp/cover.jpg");
        assert_eq!(playback.position_ms, 1500);
        assert!(playback.playing);
        conn.close_sync(gio::Cancellable::NONE).unwrap();
        server.join().unwrap();
    }
}
