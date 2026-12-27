//! Pointer and touchpad input helpers. Touchpads (including Windows Precision
//! Touchpads) drive the standard cursor and pointer messages, so they use the
//! same pipeline as a mouse, with adaptive smoothing done in the engine.

pub mod pointer;
