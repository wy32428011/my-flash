//! 下载引擎。不得依赖 `tauri`。

pub mod category;
pub mod checksum;
pub mod db;
pub mod download;
pub mod error;
pub mod filename;
pub mod limiter;
pub mod links;
pub mod manager;
pub mod media;
pub mod probe;
pub mod stream;
pub mod torrent;
pub mod updater;

#[cfg(test)]
mod bt_tests;
#[cfg(test)]
mod tests;
