//! 深度マップ_Su の汎用プラグイン（選択→解析→保存→配置）。
pub use depth_map_core::{core, job, pending};
pub mod detach;
pub mod gui;
pub mod host;
pub mod plugin;
#[cfg(feature = "selftest")]
pub mod probe;
#[cfg(feature = "selftest")]
pub mod selftest;
