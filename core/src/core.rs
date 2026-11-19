use serde::{Deserialize, Serialize};

/// 解析時点の入力。後から編集されても生成物の時間を変更しない。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceSnapshot {
    pub scene_id: i32,
    pub object_id: i64,
    pub name: String,
    pub layer: usize,
    pub start: usize,
    pub end: usize,
    pub fps_num: u32,
    pub fps_den: u32,
    pub alias: String,
    pub apply_effects: bool,
}

impl SourceSnapshot {
    pub fn needs_reanalysis(&self, current: &Self) -> bool {
        self.scene_id != current.scene_id
            || self.layer != current.layer
            || self.start != current.start
            || self.end != current.end
            || self.fps_num != current.fps_num
            || self.fps_den != current.fps_den
            || self.alias != current.alias
            || self.apply_effects != current.apply_effects
    }
}
