//! The speech jammer: a user's voice is played back into the voice channel as they speak. Hearing yourself a
//! moment late (delayed auditory feedback) makes speaking very hard.

mod feed;

use std::collections::HashMap;
use std::num::NonZeroU8;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serenity::all::{GuildId, UserId};
use songbird::driver::{DecodeConfig, DecodeMode};
use songbird::events::context_data::VoiceTick;
use songbird::events::{CoreEvent, Event, EventContext, EventHandler};
use songbird::tracks::TrackHandle;
use songbird::{Call, Config};

use crate::audio::live_input;
use feed::{FeedStream, PACKET_BYTES, VoiceFeed};

/// Received voice is played out after this many packets (20 ms each): low, as the delay is what jams
const PLAYOUT_PACKETS: u8 = 2;
/// Voice read ahead of playback
const READ_AHEAD_BYTES: usize = 2 * PACKET_BYTES;

pub enum Toggled {
    On,
    Off,
}

/// The jammers of all guilds
#[derive(Default)]
pub struct Jammers {
    guilds: Mutex<HashMap<GuildId, GuildVoice>>,
}

#[derive(Default)]
struct GuildVoice {
    /// Who sends each audio stream (SSRC) of the call
    speakers: HashMap<u32, UserId>,
    /// The jammed users
    jams: HashMap<UserId, Jam>,
}

struct Jam {
    feed: Arc<VoiceFeed>,
    track: TrackHandle,
}

impl Jam {
    fn stop(&self) {
        if let Err(error) = self.track.stop() {
            tracing::warn!("stopping the speech jammer failed: {error}");
        }
    }
}

impl Jammers {
    /// Learns who speaks in a call that was just joined, and relays the voice of a jammed user
    pub fn listen(self: &Arc<Self>, guild: GuildId, call: &mut Call) {
        self.guilds().insert(guild, GuildVoice::default());
        call.remove_all_global_events();
        let listener = Listener { jammers: Arc::downgrade(self), guild };
        call.add_global_event(Event::Core(CoreEvent::SpeakingStateUpdate), listener.clone());
        call.add_global_event(Event::Core(CoreEvent::VoiceTick), listener);
    }

    pub fn is_jamming(&self, guild: GuildId, target: UserId) -> bool {
        self.guilds().get(&guild).is_some_and(|voice| voice.jams.contains_key(&target))
    }

    /// Jams `target`, or stops when they are jammed already
    pub fn toggle(&self, guild: GuildId, target: UserId, call: &mut Call) -> Toggled {
        let mut guilds = self.guilds();
        let voice = guilds.entry(guild).or_default();
        if let Some(jam) = voice.jams.remove(&target) {
            jam.stop();
            if voice.jams.is_empty() {
                call.set_config(Config::default());
            }
            return Toggled::Off;
        }
        if voice.jams.is_empty() {
            call.set_config(receiving_config());
        }
        let feed = Arc::new(VoiceFeed::default());
        let track = call.play_input(live_input(FeedStream(feed.clone()), READ_AHEAD_BYTES));
        voice.jams.insert(target, Jam { feed, track });
        Toggled::On
    }

    /// Stops all jamming in the guild; voice is no longer decoded
    pub fn stop(&self, guild: GuildId, call: &mut Call) {
        let mut guilds = self.guilds();
        let Some(voice) = guilds.get_mut(&guild) else { return };
        if voice.jams.is_empty() {
            return;
        }
        voice.jams.drain().for_each(|(_, jam)| jam.stop());
        call.set_config(Config::default());
    }

    fn remember_speaker(&self, guild: GuildId, ssrc: u32, user: UserId) {
        self.guilds().entry(guild).or_default().speakers.insert(ssrc, user);
    }

    /// Plays the voice of the jammed users from this tick
    fn relay(&self, guild: GuildId, tick: &VoiceTick) {
        let guilds = self.guilds();
        let Some(voice) = guilds.get(&guild) else { return };
        for (ssrc, data) in &tick.speaking {
            let jam = voice.speakers.get(ssrc).and_then(|user| voice.jams.get(user));
            if let (Some(jam), Some(samples)) = (jam, &data.decoded_voice) {
                jam.feed.push(samples);
            }
        }
    }

    fn guilds(&self) -> MutexGuard<'_, HashMap<GuildId, GuildVoice>> {
        self.guilds.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Receiving decodes everyone's voice, which costs CPU: only while jamming
fn receiving_config() -> Config {
    Config::default()
        .decode_mode(DecodeMode::Decode(DecodeConfig::default()))
        .playout_buffer_length(NonZeroU8::new(PLAYOUT_PACKETS).unwrap_or(NonZeroU8::MIN))
}

#[derive(Clone)]
struct Listener {
    jammers: Weak<Jammers>,
    guild: GuildId,
}

#[async_trait::async_trait]
impl EventHandler for Listener {
    async fn act(&self, context: &EventContext<'_>) -> Option<Event> {
        let jammers = self.jammers.upgrade()?;
        match context {
            EventContext::SpeakingStateUpdate(speaking) => {
                let user = speaking.user_id?;
                jammers.remember_speaker(self.guild, speaking.ssrc, UserId::new(user.0));
            }
            EventContext::VoiceTick(tick) => jammers.relay(self.guild, tick),
            _ => {}
        }
        None
    }
}
