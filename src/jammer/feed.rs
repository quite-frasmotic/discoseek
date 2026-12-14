//! The jammed user's voice, as a stream that is never empty: silence fills the gaps, so playback never waits
//! for them to speak.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, ReadBuf};

use crate::audio::BYTES_PER_FRAME;

/// Discord sends 20 ms of voice at a time (48 kHz stereo)
pub const PACKET_BYTES: usize = 960 * BYTES_PER_FRAME as usize;
/// Voice waiting to be played beyond this is dropped, to keep the delay short
const MAX_QUEUED_BYTES: usize = 3 * PACKET_BYTES;

#[derive(Default)]
pub struct VoiceFeed {
    queue: Mutex<VecDeque<u8>>,
}

impl VoiceFeed {
    /// Adds received voice: 16-bit stereo samples
    pub fn push(&self, samples: &[i16]) {
        let mut queue = self.queue();
        queue.extend(samples.iter().flat_map(|sample| (f32::from(*sample) / 32768.0).to_le_bytes()));
        let queued = queue.len();
        let excess = queued.saturating_sub(MAX_QUEUED_BYTES).next_multiple_of(BYTES_PER_FRAME as usize);
        queue.drain(..excess.min(queued));
    }

    /// Takes queued voice, or a packet of silence when there is none
    fn take(&self, limit: usize) -> Vec<u8> {
        let mut queue = self.queue();
        if queue.is_empty() {
            queue.resize(PACKET_BYTES, 0);
        }
        let taken = limit.min(queue.len());
        queue.drain(..taken).collect()
    }

    fn queue(&self) -> MutexGuard<'_, VecDeque<u8>> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Reads a feed as raw PCM
pub struct FeedStream(pub Arc<VoiceFeed>);

impl AsyncRead for FeedStream {
    fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        buf.put_slice(&self.0.take(buf.remaining()));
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
        feed.push(&[16384, -16384]);
        assert_eq!(feed.take(usize::MAX), [0.5f32.to_le_bytes(), (-0.5f32).to_le_bytes()].concat());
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
}
