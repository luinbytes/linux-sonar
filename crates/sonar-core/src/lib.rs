//! PipeWire routing, ChatMix, and mic processing for the Sonar daemon and mixer.

pub mod channel;
pub mod chatmix;
pub mod daemon;
pub mod mic;
pub mod paths;
pub mod pw;
pub mod routing;
pub mod watch;

pub use channel::Channel;
