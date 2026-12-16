//! Playback: the next track starts when the current one ends, and autoplay adds one when the queue runs out.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::sync::{Arc, Weak};
use std::time::Duration;

use rand::seq::IndexedRandom;
use serenity::all::GuildId;
use songbird::events::{Event, EventContext, EventHandler, TrackEvent};
use songbird::input::Input;
use songbird::tracks::TrackHandle;

use super::{AutoplayMode, Playback, Player};
use crate::app::App;
use crate::audio::{Decoder, SwapHandle, SwappableStream};
use crate::library_loudness::{self, LibrarySource};
use crate::sockseek::FetchedSong;
use crate::subsonic::Subsonic;
use crate::track::{LibrarySong, Track};

/// A song streamed from Soulseek ends when its download makes no progress for this long
const STREAM_STALL: Duration = Duration::from_secs(20);
/// How long to wait before reading a download again that could not be read on
const RESTART_DELAY: Duration = Duration::from_secs(1);
/// Similar songs asked for, of which autoplay picks one that was not played recently
const SIMILAR_CANDIDATES: usize = 20;

enum Next {
    /// A track plays, or is being prepared
    Busy,
    Track(Track),
    QueueEmpty(Option<Track>),
}

/// The audio of a track, and the handle to continue it from its finished file or with its measured loudness
struct PreparedAudio {
    input: Input,
    swap: SwapHandle,
    from_growing_file: bool,
    /// Normalised with the song's measurement from the start
    measured: bool,
}

impl Player {
    /// Starts the next track of the queue, unless a track is playing (or paused)
    pub async fn play_next(self: &Arc<Self>, app: &Arc<App>) {
        self.measure_queue(app);
        loop {
            match self.take_next() {
                Next::Busy => return,
                Next::Track(track) if self.start(app, track.clone()).await => return,
                Next::Track(_) => {}
                Next::QueueEmpty(_) if self.is_adding_collection() => return,
                Next::QueueEmpty(previous) if self.queue_autoplay_track(app, previous.as_ref()).await => {}
                Next::QueueEmpty(_) => {
                    self.show_track_in_voice_status(app).await;
                    return self.notify("Playback ended", None).await;
                }
            }
        }
    }

    fn take_next(&self) -> Next {
        let mut state = self.state();
        if !matches!(state.playback, Playback::Idle) {
            return Next::Busy;
        }
        match state.queue.pop_front() {
            Some(track) => {
                state.playback = Playback::Starting(track.clone());
                Next::Track(track)
            }
            None => Next::QueueEmpty(state.previous.take()),
        }
    }

    /// False when the track could not be played (it is skipped)
    async fn start(self: &Arc<Self>, app: &Arc<App>, track: Track) -> bool {
        let Some(call) = app.songbird.get(self.guild) else {
            self.state().playback = Playback::Idle;
            return true;
        };
        let audio = match prepare_audio(app, self.guild, &track).await {
            Ok(audio) => audio,
            Err(error) => {
                tracing::error!("preparing the audio of {} failed: {error:#}", track.info().title);
                self.state().playback = Playback::Idle;
                self.notify("Error", Some(&format!("Could not play {}: {error}", track.info().heading()))).await;
                return false;
            }
        };
        let handle = call.lock().await.play_input(audio.input);
        self.watch_end(app, &handle);
        tracing::info!("started playing: {} by {}", track.info().title, track.info().artist);
        match &track {
            Track::Fetched(song) => {
                self.refresh_voice_status_when_downloaded(app, song.clone());
                let song = song.clone();
                tokio::spawn(continue_from_finished_file(app.clone(), song, audio.swap, audio.from_growing_file));
            }
            Track::Library(song) if !audio.measured => {
                if let Some(library) = app.library(self.guild) {
                    let source = LibrarySource { library, id: song.id.clone() };
                    tokio::spawn(continue_fully_normalised(app.clone(), source, audio.swap));
                }
            }
            Track::Library(_) => {}
        }
        self.remember_played(&track);
        self.state().playback = Playback::Playing(track, handle);
        self.show_track_in_voice_status(app).await;
        true
    }

    fn watch_end(self: &Arc<Self>, app: &Arc<App>, handle: &TrackHandle) {
        for event in [TrackEvent::End, TrackEvent::Error] {
            let ended = TrackEnded { app: Arc::downgrade(app), player: Arc::downgrade(self) };
            if let Err(error) = handle.add_event(Event::Track(event), ended) {
                tracing::error!("watching the end of the track failed: {error}");
            }
        }
    }

    /// Marks the track as over; false when it was not the track that plays (it ended before)
    fn finish(&self, handle_id: uuid::Uuid) -> bool {
        let mut state = self.state();
        let Playback::Playing(_, handle) = &state.playback else { return false };
        if handle.uuid() != handle_id {
            return false;
        }
        if let Playback::Playing(track, _) = std::mem::take(&mut state.playback) {
            state.previous = Some(track);
        }
        true
    }

    /// Adds a track chosen by autoplay to the queue; false when autoplay is off or found nothing
    async fn queue_autoplay_track(&self, app: &App, previous: Option<&Track>) -> bool {
        let mode = self.autoplay();
        let Some(library) = app.library(self.guild).filter(|_| mode != AutoplayMode::None) else {
            return false;
        };
        let similar = match previous {
            Some(Track::Library(song)) if mode == AutoplayMode::Similar => {
                similar_song(&library, &song.id, &self.recently_played_ids()).await
            }
            _ => None,
        };
        let song = match similar {
            Some(song) => Some(song),
            None => random_song(&library).await,
        };
        let Some(song) = song else {
            self.notify("Error", Some("Failed to obtain a song for autoplay.")).await;
            return false;
        };
        self.enqueue([Track::Library(song)]);
        true
    }
}

/// A random one of the songs most similar to the library song, leaving out the recently played ones; `None`
/// when the server knows none that was not played recently
async fn similar_song(library: &Subsonic, id: &str, recently_played: &HashSet<String>) -> Option<LibrarySong> {
    let songs = library.similar_songs(id, SIMILAR_CANDIDATES).await;
    let songs = songs.inspect_err(|error| tracing::warn!("finding a similar song for autoplay failed: {error}"));
    let fresh: Vec<LibrarySong> = songs.ok()?.into_iter().filter(|song| !recently_played.contains(&song.id)).collect();
    let song = fresh.choose(&mut rand::rng()).cloned();
    if song.is_none() {
        tracing::info!(
            "the server knows no song similar to {id} that was not played recently; autoplay picks a random song"
        );
    }
    song
}

async fn random_song(library: &Subsonic) -> Option<LibrarySong> {
    let songs = library.random_songs(1).await;
    let songs = songs.inspect_err(|error| tracing::error!("finding a random song for autoplay failed: {error}"));
    songs.ok()?.into_iter().next()
}

/// Starts the next track when one ends
struct TrackEnded {
    app: Weak<App>,
    player: Weak<Player>,
}

#[async_trait::async_trait]
impl EventHandler for TrackEnded {
    async fn act(&self, context: &EventContext<'_>) -> Option<Event> {
        let (Some(app), Some(player)) = (self.app.upgrade(), self.player.upgrade()) else { return None };
        let EventContext::Track(tracks) = context else { return None };
        for (state, handle) in *tracks {
            if !player.finish(handle.uuid()) {
                continue;
            }
            if let songbird::tracks::PlayMode::Errored(error) = &state.playing {
                tracing::error!("playing the audio failed: {error}");
            }
            let (app, player) = (app.clone(), player.clone());
            tokio::spawn(async move { player.play_next(&app).await });
        }
        None
    }
}

async fn prepare_audio(app: &App, guild: GuildId, track: &Track) -> anyhow::Result<PreparedAudio> {
    let mut measured = true;
    let (decoder, from_growing_file) = match track {
        Track::Library(song) => {
            let library = app.library(guild).ok_or_else(|| anyhow::anyhow!("this server has no music library"))?;
            let url = library.stream_url(&song.id).await?;
            let measured_loudness = app.library_loudness.get(&song.id);
            measured = measured_loudness.is_some();
            let loudness = app.normalizer.known_or_tagged(measured_loudness, OsStr::new(&url)).await;
            (Decoder::url(&url, 0, app.normalizer.filter(loudness)), false)
        }
        Track::Fetched(song) => fetched_song_decoder(app, song).await?,
    };
    let (stream, swap) = SwappableStream::new(decoder.spawn()?);
    if from_growing_file {
        // Reading a download can end early (a stall, or data the peer rewrote): wait for the finished file
        swap.hold_end();
    }
    Ok(PreparedAudio { input: stream.into_input(), swap, from_growing_file, measured })
}

/// The cached file of a fetched song, or its download in progress
async fn fetched_song_decoder(app: &App, song: &FetchedSong) -> anyhow::Result<(Decoder, bool)> {
    if let Some(growing) = song.growing_file() {
        let filter = app.normalizer.filter(app.normalizer.known_or_tagged(None, growing.as_os_str()).await);
        return Ok((Decoder::growing_file(&growing, 0, STREAM_STALL, filter), true));
    }
    if song.file().is_none() {
        song.settled().await;
    }
    let file = song.file().filter(|file| file.exists());
    let file = file.ok_or_else(|| anyhow::anyhow!("the song is no longer in the cache"))?;
    let loudness = app.normalizer.known_or_tagged(song.loudness(), file.as_os_str()).await;
    Ok((Decoder::file(&file, 0, app.normalizer.filter(loudness)), false))
}

/// A song that started before it was downloaded or measured continues from its file, with its measured
/// loudness, once both are ready
async fn continue_from_finished_file(app: Arc<App>, song: Arc<FetchedSong>, swap: SwapHandle, from_growing_file: bool) {
    if song.is_settled() {
        return;
    }
    let settled = if from_growing_file { follow_download(&app, &song, &swap).await } else { song.settled().await };
    if !settled {
        return;
    }
    let measured = song.loudness();
    let Some(file) = song.file() else { return };
    if !from_growing_file && measured.is_none() {
        return;
    }
    let filter = app.normalizer.filter(app.normalizer.known_or_tagged(measured, file.as_os_str()).await);
    let Some(position) = swap.position() else { return };
    continue_with(&swap, &Decoder::file(&file, position, filter), position);
}

/// Restarts reading the download from where playback is whenever reading it fails (ffmpeg can read the end of
/// the file before its data is there) until the song settles; true when it was downloaded
async fn follow_download(app: &App, song: &FetchedSong, swap: &SwapHandle) -> bool {
    let settled = song.settled();
    tokio::pin!(settled);
    loop {
        tokio::select! {
            downloaded = &mut settled => return downloaded,
            () = swap.source_ended() => {
                tokio::time::sleep(RESTART_DELAY).await;
                restart_growing_file(app, song, swap).await;
            }
        }
    }
}

async fn restart_growing_file(app: &App, song: &FetchedSong, swap: &SwapHandle) {
    let Some(file) = song.growing_file() else { return };
    let filter = app.normalizer.filter(app.normalizer.known_or_tagged(None, file.as_os_str()).await);
    let Some(position) = swap.position() else { return };
    tracing::debug!("reading the download of {} again from {position} bytes", song.query);
    continue_with(swap, &Decoder::growing_file(&file, position, STREAM_STALL, filter), position);
}

/// A library song that started unmeasured is measured, then continues fully normalised
async fn continue_fully_normalised(app: Arc<App>, song: LibrarySource, swap: SwapHandle) {
    let Some(loudness) = library_loudness::measure(&app, &song).await else { return };
    let Some(position) = swap.position() else { return };
    match song.stream_url().await {
        Ok(url) => continue_with(&swap, &Decoder::url(&url, position, app.normalizer.filter(Some(loudness))), position),
        Err(error) => tracing::warn!("streaming library song {} again failed: {error}", song.id),
    }
}

/// The song continues from `decoder`, which starts at byte `position` of the song
fn continue_with(swap: &SwapHandle, decoder: &Decoder, position: u64) {
    match decoder.spawn() {
        Ok(stream) => drop(swap.swap(stream, position)),
        Err(error) => tracing::error!("continuing the song from another stream failed: {error}"),
    }
}
