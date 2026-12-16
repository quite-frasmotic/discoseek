//! The jammed user's voice, as a stream that is never empty: silence fills the gaps, so playback never waits
//! for them to speak. The stream is paced to real time, so the voice never waits behind buffered silence.
//!
//! Each burst of speech is scheduled a fixed delay after it arrives and played without gaps from there, so
//! the delay stays the same however unevenly the voice arrives.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use parking_lot::{Mutex, MutexGuard};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::{Instant, Sleep};

use crate::audio::{BYTES_PER_FRAME, BYTES_PER_SECOND};

/// Discord sends 20 ms of voice at a time (48 kHz stereo)
pub const PACKET_BYTES: usize = 960 * BYTES_PER_FRAME as usize;
/// The stream runs this far ahead of real time, so the mixer never waits for it (it would stall all playback)
const LEAD_BYTES: u64 = 2 * PACKET_BYTES as u64;
/// Voice is played this long after it arrives (40 ms), on top of the lead
const DELAY_BYTES: u64 = BYTES_PER_SECOND / 25;
/// Voice arriving further than this from its scheduled place starts a new burst at the fixed delay
const RESYNC_BYTES: u64 = PACKET_BYTES as u64;
/// The voice is played louder than it was received (about +9.5 dB); the mixer soft-clips peaks
const GAIN: f32 = 3.0;

pub struct VoiceFeed {
    started: Instant,
    line: Mutex<DelayLine>,
}

impl VoiceFeed {
    pub fn new() -> Self {
        Self { started: Instant::now(), line: Mutex::default() }
    }

    /// Adds received voice: 16-bit stereo samples
    pub fn push(&self, samples: &[i16]) {
        let bytes: Vec<u8> =
            samples.iter().flat_map(|sample| (f32::from(*sample) / 32768.0 * GAIN).to_le_bytes()).collect();
        let scheduled = self.played_bytes() + LEAD_BYTES + DELAY_BYTES;
        self.line().write(scheduled, &bytes);
    }

    /// Takes the next `len` bytes of voice, silent where none was scheduled (`len` is a whole number of frames)
    fn take(&self, len: usize) -> Vec<u8> {
        self.line().read(len)
    }

    /// Bytes that real-time playback has reached since the feed started, in whole frames
    fn played_bytes(&self) -> u64 {
        let played = self.started.elapsed().as_secs_f64() * BYTES_PER_SECOND as f64;
        played as u64 / BYTES_PER_FRAME * BYTES_PER_FRAME
    }

    fn line(&self) -> MutexGuard<'_, DelayLine> {
        self.line.lock()
    }
}

/// Voice placed at stream positions ahead of the reader
#[derive(Default)]
struct DelayLine {
    /// The bytes from the read position on
    buffer: VecDeque<u8>,
    read: u64,
    write: u64,
}

impl DelayLine {
    /// Writes after the previous voice, or at `scheduled` when that is too far from it
    fn write(&mut self, scheduled: u64, bytes: &[u8]) {
        if self.write < self.read || self.write.abs_diff(scheduled) > RESYNC_BYTES {
            self.write = scheduled.max(self.read);
        }
        let start = (self.write - self.read) as usize;
        let end = start + bytes.len();
        if self.buffer.len() < end {
            self.buffer.resize(end, 0);
        }
        self.buffer.range_mut(start..end).zip(bytes).for_each(|(slot, byte)| *slot = *byte);
        self.write += bytes.len() as u64;
    }

    fn read(&mut self, len: usize) -> Vec<u8> {
        let mut taken: Vec<u8> = self.buffer.drain(..len.min(self.buffer.len())).collect();
        taken.resize(len, 0);
        self.read += len as u64;
        taken
    }
}

/// Reads a feed as raw PCM, no faster than it plays
pub struct FeedStream {
    feed: Arc<VoiceFeed>,
    sent: u64,
    wait: Pin<Box<Sleep>>,
}

impl FeedStream {
    pub fn new(feed: Arc<VoiceFeed>) -> Self {
        let wait = Box::pin(tokio::time::sleep_until(feed.started));
        Self { feed, sent: 0, wait }
    }

    /// Bytes that may be sent now: up to real time plus the lead, in whole frames
    fn allowed(&self) -> u64 {
        (self.feed.played_bytes() + LEAD_BYTES).saturating_sub(self.sent)
    }

    /// When the next packet may be sent
    fn next_packet_time(&self) -> Instant {
        let due = (self.sent + PACKET_BYTES as u64).saturating_sub(LEAD_BYTES);
        self.feed.started + Duration::from_secs_f64(due as f64 / BYTES_PER_SECOND as f64)
    }
}

impl AsyncRead for FeedStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let limit = this.allowed().min(buf.remaining() as u64 / BYTES_PER_FRAME * BYTES_PER_FRAME);
        if limit == 0 {
            let next = this.next_packet_time();
            this.wait.as_mut().reset(next);
            std::task::ready!(this.wait.as_mut().poll(cx));
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let taken = this.feed.take(limit as usize);
        this.sent += taken.len() as u64;
        buf.put_slice(&taken);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEDULED: usize = (LEAD_BYTES + DELAY_BYTES) as usize;
    const SAMPLE: i16 = 12345;

    /// One packet of voice
    fn packet() -> Vec<i16> {
        vec![SAMPLE; PACKET_BYTES / 4]
    }

    fn is_voice(bytes: &[u8]) -> bool {
        let sample = (f32::from(SAMPLE) / 32768.0 * GAIN).to_le_bytes();
        bytes.chunks(sample.len()).all(|chunk| chunk == sample)
    }

    #[tokio::test(start_paused = true)]
    async fn plays_voice_after_the_fixed_delay() {
        let feed = VoiceFeed::new();
        feed.push(&[4096, -4096]);
        assert_eq!(feed.take(SCHEDULED), vec![0; SCHEDULED]);
        let expected = [(0.125 * GAIN).to_le_bytes(), (-0.125 * GAIN).to_le_bytes()].concat();
        assert_eq!(feed.take(expected.len()), expected);
    }

    #[tokio::test(start_paused = true)]
    async fn keeps_late_voice_right_after_the_previous() {
        let feed = VoiceFeed::new();
        feed.push(&packet());
        tokio::time::advance(Duration::from_millis(30)).await;
        feed.push(&packet());
        feed.take(SCHEDULED);
        assert!(is_voice(&feed.take(2 * PACKET_BYTES)));
    }

    #[tokio::test(start_paused = true)]
    async fn schedules_voice_after_a_pause_at_the_fixed_delay() {
        let feed = VoiceFeed::new();
        feed.push(&packet());
        tokio::time::advance(Duration::from_secs(1)).await;
        feed.take(BYTES_PER_SECOND as usize);
        feed.push(&packet());
        assert_eq!(feed.take(SCHEDULED), vec![0; SCHEDULED]);
        assert!(is_voice(&feed.take(PACKET_BYTES)));
    }

    #[tokio::test(start_paused = true)]
    async fn sends_no_faster_than_real_time() {
        let mut stream = FeedStream::new(Arc::new(VoiceFeed::new()));
        assert_eq!(read_available(&mut stream).await, LEAD_BYTES);
        tokio::time::advance(Duration::from_millis(100)).await;
        assert_eq!(read_available(&mut stream).await, BYTES_PER_SECOND / 10);
    }

    async fn read_available(stream: &mut FeedStream) -> u64 {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0; 64 * PACKET_BYTES];
        let mut total = 0;
        while let Ok(Ok(read)) = tokio::time::timeout(Duration::ZERO, stream.read(&mut buf)).await {
            total += read as u64;
        }
        total
    }
}
