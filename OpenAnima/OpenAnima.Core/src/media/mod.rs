//! Media decoding: GIF, PNG and APNG into premultiplied BGRA frames.

pub mod chroma;
pub mod decode;
pub mod resample;
pub mod wmf;
pub mod apng_encoder;
pub mod stream;

pub use chroma::{apply_chroma_key_inplace, ChromaKeyConfig};
pub use decode::{decode_file, decode_first_frame, FrameSet};
pub use resample::{resample_bilinear_into, resample_nearest_into};
pub use stream::FrameProvider;
