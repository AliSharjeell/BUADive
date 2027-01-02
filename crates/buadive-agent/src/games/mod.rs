//! Built-in local game engines and their Linux board / visual helpers: chess, tic-tac-toe,
//! falling blocks, repeated game contacts, browser gameplay input, `play` scripts and the
//! small detector they look with.

pub(crate) mod bot;
pub(crate) mod detect;
#[cfg(target_os = "linux")]
pub(crate) mod linux_blocks;
#[cfg(target_os = "linux")]
pub(crate) mod linux_board;
#[cfg(target_os = "linux")]
pub(crate) mod linux_gameplay;
pub mod play;
#[cfg(target_os = "linux")]
pub(crate) mod repeat_game;
pub(crate) mod search;
pub mod tictactoe;
