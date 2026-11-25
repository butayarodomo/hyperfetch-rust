//! Native messaging host HyperFetch (Tahap B).
//!
//! `native` = framing 4-byte LE dua arah di atas sepasang stream (stdin/stdout) plus klien
//! bridge lokal, port dari `src_host/NativeHostProgram.cs`.

pub mod native;
