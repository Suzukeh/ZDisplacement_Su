//! AviUtl2 APIへの窓口。ホストAPIはUI操作/ホストコールバックからだけ呼ぶ。
use crate::{
    core::SourceSnapshot,
    job::{SavedMap, as_number, map_items},
    plugin::{EDIT, GENERATION},
};
use anyhow::{Context, Result, anyhow, ensure};
use aviutl2::generic::{EditSection, ObjectHandle};
use std::sync::atomic::Ordering;

#[derive(Clone)]
pub struct Target {
    pub object: ObjectHandle,
    pub source: SourceSnapshot,
    pub generation: u64,
}

fn snapshot(
    section: &EditSection,
    object: ObjectHandle,
    apply_effects: bool,
) -> Result<SourceSnapshot> {
    let position = section.get_object_layer_frame(object)?;
    Ok(SourceSnapshot {
        scene_id: section.info.scene_id,
        object_id: section.get_object_id(object)?,
        name: section
            .get_object_name(object)?
            .unwrap_or_else(|| "選択オブジェクト".into()),
        layer: position.layer,
        start: position.start,
        end: position.end,
        fps_num: (*section.info.fps.numer()).try_into()?,
        fps_den: (*section.info.fps.denom()).try_into()?,
        alias: section.get_object_alias(object)?,
        apply_effects,
    })
}

pub fn selected(apply_effects: bool) -> Result<Target> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    let generation = GENERATION.load(Ordering::SeqCst);
    EDIT.call_edit_section(move |section| -> Result<Target> {
        let selected = section.get_selected_objects()?;
        ensure!(
            selected.len() == 1,
            "解析するオブジェクトを1つ選択してください"
        );
        Ok(Target {
            object: selected[0],
            source: snapshot(section, selected[0], apply_effects)?,
            generation,
        })
    })?
}

/// 選択状態に依存せず、指定レイヤー・フレームのオブジェクトを対象にする（自動検証用）。
pub fn target_at(layer: usize, frame: usize, apply_effects: bool) -> Result<Target> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    let generation = GENERATION.load(Ordering::SeqCst);
    EDIT.call_edit_section(move |section| -> Result<Target> {
        let object = section
            .find_object_after(layer, frame)?
            .context("指定位置にオブジェクトがありません")?;
        Ok(Target {
            object,
            source: snapshot(section, object, apply_effects)?,
            generation,
        })
    })?
}

pub fn has_object(layer: usize, frame: usize) -> bool {
    if !EDIT.is_ready() {
        return false;
    }
    EDIT.call_edit_section(move |section| {
        section
            .find_object_after(layer, frame)
            .ok()
            .flatten()
            .is_some()
    })
    .unwrap_or(false)
}

/// 検証用: 画像ファイルを1レイヤー目に置く（本番UIには出さない）。
pub fn add_media(file: &str, layer: usize, frame: usize, length: Option<usize>) -> Result<usize> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    let file = file.to_owned();
    EDIT.call_edit_section(move |section| -> Result<usize> {
        let object = section
            .create_object_from_media_file(&file, layer, frame, length)
            .context("画像オブジェクトを作成できません")?;
        Ok(section.get_object_layer_frame(object)?.start)
    })?
}

/// 検証用: 配置済みオブジェクトの名前と深度マップ項目を読み戻してJSON化する。
pub fn dump_objects() -> Result<serde_json::Value> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    EDIT.call_edit_section(|section| -> Result<serde_json::Value> {
        let mut objects = Vec::new();
        for layer in 0..=section.info.layer_max {
            let mut frame = 0;
            while let Some(object) = section.find_object_after(layer, frame)? {
                let position = section.get_object_layer_frame(object)?;
                let name = section.get_object_name(object)?.unwrap_or_default();
                let mut items = serde_json::Map::new();
                if section.count_object_effect(object, "深度マップ_Su")? > 0 {
                    for item in [
                        "保存フォルダー",
                        "解析FPS",
                        "解析フレーム数",
                        "再生速度[%]",
                        "開始位置[秒]",
                    ] {
                        if let Ok(value) =
                            section.get_object_effect_item(object, "深度マップ_Su", 0, item)
                        {
                            items.insert(item.to_string(), value.into());
                        }
                    }
                }
                objects.push(serde_json::json!({
                    "layer": position.layer, "start": position.start, "end": position.end,
                    "name": name, "items": items,
                }));
                frame = position.end + 1;
            }
        }
        Ok(serde_json::json!({ "objects": objects }))
    })?
}

pub fn validate_target(target: &Target) -> Result<()> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    ensure!(
        target.generation == GENERATION.load(Ordering::SeqCst),
        "プロジェクトが変わりました。対象を選び直してください"
    );
    let target = target.clone();
    EDIT.call_edit_section(move |section| -> Result<()> {
        ensure!(
            section.info.scene_id == target.source.scene_id,
            "解析元のシーンに戻ってください"
        );
        let current = snapshot(section, target.object, target.source.apply_effects)?;
        ensure!(
            !target.source.needs_reanalysis(&current),
            "解析中に入力が変更されました。再解析してください"
        );
        Ok(())
    })?
}

pub fn check_saved_source(saved: &SourceSnapshot) -> Result<bool> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    let saved = saved.clone();
    EDIT.call_edit_section(move |section| -> Result<bool> {
        ensure!(
            section.info.scene_id == saved.scene_id,
            "解析元のシーンで確認してください"
        );
        let object = section
            .find_object_after(saved.layer, saved.start)?
            .context("解析元が見つかりません")?;
        let current = snapshot(section, object, saved.apply_effects)?;
        Ok(saved.needs_reanalysis(&current))
    })?
}

/// 作成後に全項目を読み戻す。作成と同じ編集セクション内での削除はSDKで禁止される。
pub fn place_map(map: &SavedMap, layer: usize) -> Result<()> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    ensure!(layer > 0, "配置レイヤーは1以上で指定してください");
    let items = map_items(map)?;
    let saved = map.clone();
    EDIT.call_edit_section(move |section| -> Result<()> {
        ensure!(
            section.info.scene_id == saved.source.scene_id,
            "解析元のシーンへ戻って配置してください"
        );
        let object = section
            .create_object(
                "深度マップ_Su",
                layer - 1,
                saved.source.start,
                Some(saved.job.frame_count),
            )
            .context("マップを配置できません。スクリプトの導入と配置先の空きを確認してください")?;
        for (name, value) in items {
            section
                .set_object_effect_item(object, "深度マップ_Su", 0, name, &value)
                .with_context(|| {
                    format!("{name}の設定に失敗しました。配置済みオブジェクトを確認してください")
                })?;
            let actual = section.get_object_effect_item(object, "深度マップ_Su", 0, name)?;
            let equal = if name == "保存フォルダー" {
                actual == value
            } else {
                match (as_number(&actual), as_number(&value)) {
                    (Some(left), Some(right)) => (left - right).abs() < 0.00001,
                    _ => actual == value,
                }
            };
            ensure!(equal, "{name}の読み戻しが一致しません: {actual}");
        }
        section.set_object_name(object, Some(&format!("深度: {}", saved.source.name)))?;
        let actual = section.get_object_layer_frame(object)?;
        ensure!(
            actual.start == saved.source.start && actual.end == saved.source.end,
            "配置期間が一致しません"
        );
        Ok(())
    })
    .map_err(|e| anyhow!(e))?
}

/// 検証用: 指定オブジェクトの効果項目を書き換え、変更前の値を返す（再解析検知の確認用）。
#[cfg(feature = "selftest")]
pub fn set_item(
    layer: usize,
    frame: usize,
    effect: &str,
    item: &str,
    value: &str,
) -> Result<String> {
    ensure!(EDIT.is_ready(), "プラグイン登録が完了していません");
    let (effect, item, value) = (effect.to_owned(), item.to_owned(), value.to_owned());
    EDIT.call_edit_section(move |section| -> Result<String> {
        let object = section
            .find_object_after(layer, frame)?
            .context("指定位置にオブジェクトがありません")?;
        let before = section.get_object_effect_item(object, &effect, 0, &item)?;
        section.set_object_effect_item(object, &effect, 0, &item, &value)?;
        Ok(before)
    })?
}
