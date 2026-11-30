//! macOS: VideoToolbox's decoded CVPixelBuffer, handed to the UI without copying.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};

/// '420f': biplanar 4:2:0, full range. The only format GPUI's surface renderer takes.
pub const FULL_RANGE_NV12: u32 = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;

/// A decoded CoreVideo pixel buffer, shared by reference count.
#[derive(Clone)]
pub struct PixelBuffer(CFRetained<CVPixelBuffer>);

// SAFETY: CoreVideo buffers are CF objects whose retain / release are atomic, so the handle may
// move between and be shared by threads. The decoder has finished writing the pixels before the
// buffer is handed out, and nothing here writes them.
unsafe impl Send for PixelBuffer {}
// SAFETY: as for Send; every method takes &self and only reads.
unsafe impl Sync for PixelBuffer {}

impl PixelBuffer {
    /// Retains the CVPixelBufferRef that FFmpeg's VideoToolbox frames carry in `data[3]`.
    ///
    /// # Safety
    /// `ptr` must be null or a valid CVPixelBufferRef.
    pub(crate) unsafe fn retain(ptr: *mut c_void) -> Option<Self> {
        let ptr = NonNull::new(ptr.cast::<CVPixelBuffer>())?;
        // SAFETY: the caller guarantees a valid CVPixelBufferRef; retain adds our own reference,
        // so FFmpeg recycling its frame does not free the buffer.
        Some(Self(unsafe { CFRetained::retain(ptr) }))
    }

    /// The buffer for a renderer, e.g. GPUI's `Window::paint_surface`.
    pub fn cf(&self) -> &CFRetained<CVPixelBuffer> {
        &self.0
    }

    /// CoreVideo pixel format (an OSType such as '420f').
    pub fn pixel_format(&self) -> u32 {
        CVPixelBufferGetPixelFormatType(&self.0)
    }

    pub fn size(&self) -> (u32, u32) {
        (
            CVPixelBufferGetWidth(&self.0) as u32,
            CVPixelBufferGetHeight(&self.0) as u32,
        )
    }
}
