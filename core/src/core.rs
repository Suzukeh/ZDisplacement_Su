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

/// 解析対象にするオブジェクトを、ホストの選択状態から1件に決める。
///
/// AviUtl2 の通常クリックはオブジェクト設定ウィンドウの対象（フォーカス）を変えるだけで、
/// 選択一覧（複数選択用）には入らない。そのため選択が0件ならフォーカスを対象にする。
pub fn pick_target<T: Copy>(selected: &[T], focused: Option<T>) -> anyhow::Result<T> {
    match (selected, focused) {
        ([one], _) => Ok(*one),
        ([], Some(focused)) => Ok(focused),
        _ => anyhow::bail!(
            "解析するオブジェクトをクリックして選んでください（複数選択中は1つにしてください）"
        ),
    }
}
