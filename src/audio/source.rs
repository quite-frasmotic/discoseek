//! Audio for songbird: ffmpeg decodes and normalises a song to raw PCM, and the stream can switch to another
//! ffmpeg process mid-song without a gap (to continue from a finished download, or with a better loudness
//! normalisation).

use std::ffi::OsString;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use songbird::input::{
    AsyncAdapterStream, AsyncMediaSource, AudioStream, AudioStreamError, Input, LiveInput, RawAdapter,
};
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio::process::{Child, ChildStdout, Command};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
/// One interleaved f32 sample per channel
const BYTES_PER_FRAME: u64 = 4 * CHANNELS as u64;
const BYTES_PER_SECOND: u64 = BYTES_PER_FRAME * SAMPLE_RATE as u64;
/// Decoded audio kept ahead of playback
const BUFFER_BYTES: usize = BYTES_PER_SECOND as usize * 2;
const CATCH_UP_CHUNK: usize = 16 * 1024;
const RECONNECT_OPTIONS: [&str; 6] = ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"];

/// What ffmpeg plays: its input, the options before it, and the audio filter
pub struct Decoder {
    input_options: Vec<String>,
    input: OsString,
    filter: String,
}

impl Decoder {
    /// A song streamed over HTTP
    pub fn url(url: &str, filter: String) -> Self {
        let input_options = RECONNECT_OPTIONS.iter().map(|&option| option.into()).collect();
        Self { input_options, input: url.into(), filter }
    }

    /// A file, from `start` bytes of decoded audio on
    pub fn file(path: &std::path::Path, start: u64, filter: String) -> Self {
        let seconds = start as f64 / BYTES_PER_SECOND as f64;
        Self { input_options: vec!["-ss".into(), format!("{seconds:.6}")], input: path.into(), filter }
    }

    /// A download in progress, read as it grows; it ends when the file has not grown for `stall`
    pub fn growing_file(path: &std::path::Path, stall: Duration, filter: String) -> Self {
        let options = vec!["-follow".into(), "1".into(), "-rw_timeout".into(), stall.as_micros().to_string()];
        Self { input_options: options, input: path.into(), filter }
    }

    pub fn spawn(&self) -> io::Result<FfmpegStream> {
        let mut child = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
            .args(&self.input_options)
            .arg("-i")
            .arg(&self.input)
            .args(["-vn", "-af", &self.filter, "-f", "f32le", "-ar", &SAMPLE_RATE.to_string()])
            .args(["-ac", &CHANNELS.to_string(), "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("ffmpeg has no output"))?;
        Ok(FfmpegStream { _child: child, stdout })
    }
}

/// The decoded PCM of an ffmpeg process, which is killed when this is dropped
pub struct FfmpegStream {
    _child: Child,
    stdout: ChildStdout,
}

impl AsyncRead for FfmpegStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

/// Plays a stream and can continue it from another one; see [`SwapHandle`]
pub struct SwappableStream {
    current: FfmpegStream,
    next: Option<Replacement>,
    position: u64,
    slot: Arc<SwapSlot>,
    scratch: Vec<u8>,
}

/// A stream that starts at byte `start` of the song
struct Replacement {
    stream: FfmpegStream,
    start: u64,
}

#[derive(Default)]
struct SwapSlot {
    position: AtomicU64,
    pending: Mutex<Option<Replacement>>,
}

/// Continues a playing song from another stream. It does nothing once the song is over.
#[derive(Clone)]
pub struct SwapHandle(Weak<SwapSlot>);

impl SwapHandle {
    /// How many bytes of the song were decoded; `None` when the song is over
    pub fn position(&self) -> Option<u64> {
        self.0.upgrade().map(|slot| slot.position.load(Ordering::Relaxed))
    }

    /// The song continues from `stream`, which starts at byte `start` of the song (taken from
    /// [`Self::position`]); the part that was played meanwhile is skipped. False when the song is over.
    pub fn swap(&self, stream: FfmpegStream, start: u64) -> bool {
        let Some(slot) = self.0.upgrade() else { return false };
        *slot.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Replacement { stream, start });
        true
    }
}

impl SwappableStream {
    pub fn new(stream: FfmpegStream) -> (Self, SwapHandle) {
        let slot = Arc::new(SwapSlot::default());
        let handle = SwapHandle(Arc::downgrade(&slot));
        let stream = Self { current: stream, next: None, position: 0, slot, scratch: vec![0; CATCH_UP_CHUNK] };
        (stream, handle)
    }

    /// The songbird input of the stream
    pub fn into_input(self) -> Input {
        let buffered = AsyncAdapterStream::new(Box::new(self), BUFFER_BYTES);
        let raw = RawAdapter::new(buffered, SAMPLE_RATE, CHANNELS);
        Input::Live(LiveInput::Raw(AudioStream { input: Box::new(raw) }), None)
    }

    fn take_pending(&mut self) {
        let pending = self.slot.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if pending.is_some() {
            self.next = pending;
        }
    }

    /// Reads the replacement up to the current position. Ready(true) when it got there, Ready(false) when it
    /// ended first (it is dropped).
    fn poll_catch_up(&mut self, cx: &mut Context<'_>) -> Poll<bool> {
        let Some(next) = self.next.as_mut() else { return Poll::Ready(false) };
        while next.start < self.position {
            let wanted = (self.position - next.start).min(self.scratch.len() as u64) as usize;
            let mut skipped = ReadBuf::new(&mut self.scratch[..wanted]);
            match Pin::new(&mut next.stream).poll_read(cx, &mut skipped) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) if !skipped.filled().is_empty() => next.start += skipped.filled().len() as u64,
                Poll::Ready(_) => {
                    self.next = None;
                    return Poll::Ready(false);
                }
            }
        }
        Poll::Ready(true)
    }

    /// Switches to the replacement once it caught up, at a frame boundary
    fn poll_switch(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.next.is_none() || !self.position.is_multiple_of(BYTES_PER_FRAME) {
            return Poll::Ready(());
        }
        let caught_up = ready!(self.poll_catch_up(cx));
        if caught_up && let Some(next) = self.next.take() {
            self.current = next.stream;
        }
        Poll::Ready(())
    }

    /// Reads the current stream; while a switch waits for a frame boundary, only up to that boundary
    fn poll_read_current(&mut self, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<usize>> {
        let to_boundary = (BYTES_PER_FRAME - self.position % BYTES_PER_FRAME) % BYTES_PER_FRAME;
        if self.next.is_none() || to_boundary == 0 {
            let before = buf.filled().len();
            ready!(Pin::new(&mut self.current).poll_read(cx, buf))?;
            return Poll::Ready(Ok(buf.filled().len() - before));
        }
        let mut partial = [0; BYTES_PER_FRAME as usize];
        let mut limited = ReadBuf::new(&mut partial[..(to_boundary as usize).min(buf.remaining())]);
        ready!(Pin::new(&mut self.current).poll_read(cx, &mut limited))?;
        buf.put_slice(limited.filled());
        Poll::Ready(Ok(limited.filled().len()))
    }
}

impl AsyncRead for SwappableStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.take_pending();
        let _ = this.poll_switch(cx);
        let read = ready!(this.poll_read_current(cx, buf))?;
        if read == 0 && this.next.is_some() {
            // The current stream ended while its replacement catches up: wait for it
            ready!(this.poll_switch(cx));
            if this.next.is_none() {
                return Pin::new(this).poll_read(cx, buf);
            }
        }
        this.position += read as u64;
        this.slot.position.store(this.position, Ordering::Relaxed);
        Poll::Ready(Ok(()))
    }
}

impl AsyncSeek for SwappableStream {
    fn start_seek(self: Pin<&mut Self>, _position: io::SeekFrom) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn poll_complete(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Poll::Ready(Err(io::ErrorKind::Unsupported.into()))
    }
}

#[async_trait::async_trait]
impl AsyncMediaSource for SwappableStream {
    fn is_seekable(&self) -> bool {
        false
    }

    async fn byte_len(&self) -> Option<u64> {
        None
    }

    async fn try_resume(&mut self, _offset: u64) -> Result<Box<dyn AsyncMediaSource>, AudioStreamError> {
        Err(AudioStreamError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    const TEST_SECONDS: u64 = 3;

    async fn test_file(name: &str) -> Option<std::path::PathBuf> {
        let path = std::env::temp_dir().join(format!("discoseek-{name}-{}.flac", std::process::id()));
        let tone = format!("sine=frequency=440:duration={TEST_SECONDS}");
        let status = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", &tone])
            .arg(&path)
            .status()
            .await
            .ok()?;
        status.success().then_some(path)
    }

    #[tokio::test]
    async fn swaps_without_losing_or_repeating_audio() {
        let Some(path) = test_file("swap").await else { return };
        let (mut stream, swap) = SwappableStream::new(Decoder::file(&path, 0, "anull".into()).spawn().unwrap());
        let mut start = vec![0; BYTES_PER_SECOND as usize];
        stream.read_exact(&mut start).await.unwrap();
        let position = swap.position().unwrap();
        assert!(swap.swap(Decoder::file(&path, position, "anull".into()).spawn().unwrap(), position));
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.unwrap();
        std::fs::remove_file(&path).unwrap();

        let total = (start.len() + rest.len()) as u64;
        assert!(total.abs_diff(TEST_SECONDS * BYTES_PER_SECOND) < BYTES_PER_FRAME * 64, "decoded {total} bytes");
        assert!(stream.slot.pending.lock().unwrap().is_none(), "the replacement was not taken");
        assert!(stream.next.is_none(), "the replacement was not used");
    }

    #[tokio::test]
    async fn songbird_can_decode_the_stream() {
        let Some(path) = test_file("decode").await else { return };
        let (stream, _) = SwappableStream::new(Decoder::file(&path, 0, "anull".into()).spawn().unwrap());
        let codecs = songbird::input::codecs::get_codec_registry();
        let playable = stream.into_input().make_playable_async(codecs, songbird::input::codecs::get_probe()).await;
        std::fs::remove_file(&path).unwrap();
        assert!(playable.is_ok(), "songbird cannot play the stream: {:?}", playable.err());
    }
}
