//! Decoding, loudness normalisation and the audio stream songbird plays.

mod loudness;
mod source;

pub use loudness::{Loudness, Normalizer};
pub use source::{Decoder, SwapHandle, SwappableStream};
