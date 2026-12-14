//! Raw PCM produced as it plays (48 kHz stereo f32), turned into a songbird input.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use songbird::input::{
    AsyncAdapterStream, AsyncMediaSource, AudioStream, AudioStreamError, Input, LiveInput, RawAdapter,
};
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
/// One interleaved f32 sample per channel
pub const BYTES_PER_FRAME: u64 = 4 * CHANNELS as u64;
pub const BYTES_PER_SECOND: u64 = BYTES_PER_FRAME * SAMPLE_RATE as u64;

/// A songbird input that plays `stream`, read ahead by up to `buffer_bytes`
pub fn live_input<S>(stream: S, buffer_bytes: usize) -> Input
where
    S: AsyncRead + Send + Sync + Unpin + 'static,
{
    let buffered = AsyncAdapterStream::new(Box::new(Live(stream)), buffer_bytes);
    let raw = RawAdapter::new(buffered, SAMPLE_RATE, CHANNELS);
    Input::Live(LiveInput::Raw(AudioStream { input: Box::new(raw) }), None)
}

/// A stream that can only be read forward
struct Live<S>(S);

impl<S: AsyncRead + Unpin> AsyncRead for Live<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S> AsyncSeek for Live<S> {
    fn start_seek(self: Pin<&mut Self>, _position: io::SeekFrom) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn poll_complete(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Poll::Ready(Err(io::ErrorKind::Unsupported.into()))
    }
}

#[async_trait::async_trait]
impl<S: AsyncRead + Send + Sync + Unpin> AsyncMediaSource for Live<S> {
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
