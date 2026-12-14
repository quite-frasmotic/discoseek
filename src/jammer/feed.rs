//! The jammed user's voice, as a stream that is never empty: silence fills the gaps, so playback never waits
//! for them to speak. The stream is paced to real time, so the voice never waits behind buffered silence.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::{Instant, Sleep};

use crate::audio::{BYTES_PER_FRAME, BYTES_PER_SECOND};

/// Discord sends 20 ms of voice at a time (48 kHz stereo)
pub const PACKET_BYTES: usize = 960 * BYTES_PER_FRAME as usize;
/// Voice waiting to be played beyond this is dropped, to keep the delay short
const MAX_QUEUED_BYTES: usize = 2 * PACKET_BYTES;
/// The stream runs this far ahead of real time, so the mixer never waits for it (it would stall all playback)
const LEAD_BYTES: u64 = 2 * PACKET_BYTES as u64;
/// The voice is played louder than it was received (about +9.5 dB); the mixer soft-clips peaks
const GAIN: f32 = 3.0;

#[derive(Default)]
pub struct VoiceFeed {
    queue: Mutex<VecDeque<u8>>,
}

impl VoiceFeed {
    /// Adds received voice: 16-bit stereo samples
    pub fn push(&self, samples: &[i16]) {
        let mut queue = self.queue();
        queue.extend(samples.iter().flat_map(|sample| (f32::from(*sample) / 32768.0 * GAIN).to_le_bytes()));
        let queued = queue.len();
        let excess = queued.saturating_sub(MAX_QUEUED_BYTES).next_multiple_of(BYTES_PER_FRAME as usize);
        queue.drain(..excess.min(queued));
    }

    /// Takes queued voice, or silence when there is none (`limit` is a whole number of frames)
    fn take(&self, limit: usize) -> Vec<u8> {
        let mut queue = self.queue();
        if queue.is_empty() {
            return vec![0; limit.min(PACKET_BYTES)];
        }
        let taken = limit.min(queue.len());
        queue.drain(..taken).collect()
    }

    fn queue(&self) -> MutexGuard<'_, VecDeque<u8>> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Reads a feed as raw PCM, no faster than it plays
pub struct FeedStream {
    feed: Arc<VoiceFeed>,
    started: Instant,
    sent: u64,
    wait: Pin<Box<Sleep>>,
}

impl FeedStream {
    pub fn new(feed: Arc<VoiceFeed>) -> Self {
        let started = Instant::now();
        Self { feed, started, sent: 0, wait: Box::pin(tokio::time::sleep_until(started)) }
    }

    /// Bytes that may be sent now: up to real time plus the lead, in whole frames
    fn allowed(&self) -> u64 {
        let played = self.started.elapsed().as_secs_f64() * BYTES_PER_SECOND as f64;
        let due = played as u64 + LEAD_BYTES;
        due.saturating_sub(self.sent) / BYTES_PER_FRAME * BYTES_PER_FRAME
    }

    /// When the next packet may be sent
    fn next_packet_time(&self) -> Instant {
        let due = (self.sent + PACKET_BYTES as u64).saturating_sub(LEAD_BYTES);
        self.started + Duration::from_secs_f64(due as f64 / BYTES_PER_SECOND as f64)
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

    #[test]
    fn plays_silence_until_voice_arrives() {
        let feed = VoiceFeed::default();
        assert_eq!(feed.take(usize::MAX), vec![0; PACKET_BYTES]);
        feed.push(&[4096, -4096]);
        let expected = [(0.125 * GAIN).to_le_bytes(), (-0.125 * GAIN).to_le_bytes()].concat();
        assert_eq!(feed.take(usize::MAX), expected);
    }

    #[test]
    fn drops_old_voice_to_keep_the_delay_short() {
        let feed = VoiceFeed::default();
        let packet = vec![1; PACKET_BYTES / 4];
        for _ in 0..10 {
            feed.push(&packet);
        }
        assert_eq!(feed.take(usize::MAX).len(), MAX_QUEUED_BYTES);
    }

    #[tokio::test(start_paused = true)]
    async fn sends_no_faster_than_real_time() {
        let mut stream = FeedStream::new(Arc::new(VoiceFeed::default()));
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
