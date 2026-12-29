//! Shared resource limits for scenes, sessions and untrusted input.
//!
//! The live engine enforces these budgets while editing and session validation
//! applies the exact same numbers when loading (and saving) `.luma` files, so
//! every session the application can produce is also one it can load back.

/// Maximum number of objects on one canvas (desktop or panel). Also the
/// interactive budget: every dirty frame renders all visible objects.
pub const MAX_CANVAS_OBJECTS: usize = 20_000;
/// Maximum number of points in a single freehand stroke or freeform outline.
pub const MAX_STROKE_POINTS: usize = 20_000;
/// Maximum total stroke/freeform points on one canvas.
pub const MAX_CANVAS_POINTS: usize = 200_000;
/// Maximum UTF-8 byte length of a single text or sticky label.
pub const MAX_TEXT_BYTES: usize = 100_000;
/// Maximum total UTF-8 text bytes on one canvas.
pub const MAX_CANVAS_TEXT_BYTES: usize = 500_000;
/// Maximum UTF-8 byte length of a font family name loaded from a session.
pub const MAX_FONT_FAMILY_LEN: usize = 128;
/// Maximum number of freeform vertices collected with the click tool.
pub const MAX_FREEFORM_POINTS: usize = 200;
/// Maximum UTF-8 byte size of one DSL (shapes-from-text) input payload.
pub const MAX_DSL_INPUT_BYTES: usize = 64 * 1024;
/// Largest side (pixels) of an inserted raster image.
pub const MAX_IMAGE_DIMENSION: u32 = 4096;
/// Maximum decoded pixel count of one inserted image (4096 × 4096).
pub const MAX_IMAGE_PIXELS: u64 = 16_777_216;
/// Maximum base64 payload length of one inserted image (~6 MiB of binary).
pub const MAX_IMAGE_BASE64_BYTES: usize = 8 * 1024 * 1024;
/// Maximum total image payload bytes across one canvas.
pub const MAX_CANVAS_IMAGE_BYTES: usize = 24 * 1024 * 1024;
/// Largest object ID accepted in a session (2^53 − 1, the JS-safe integer
/// range: IDs travel through JSON and the WebView).
pub const MAX_OBJECT_ID: u64 = (1u64 << 53) - 1;
/// Largest marker counter accepted from a session.
pub const MAX_MARKER_COUNTER: u32 = 1_000_000;
/// Zoom bounds applied to imported sessions (matches the widest range the
/// settings sanitizer allows: `min_zoom` ≥ 0.01, `max_zoom` ≤ 100).
pub const MIN_SESSION_ZOOM: f32 = 0.01;
pub const MAX_SESSION_ZOOM: f32 = 100.0;
