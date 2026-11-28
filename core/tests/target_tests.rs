//! 解析対象の決定（ホストの選択状態 → 対象1件）。
use depth_map_core::core::pick_target;

#[test]
fn single_selection_is_used_even_if_another_object_has_focus() {
    assert_eq!(pick_target(&[7], Some(3)).unwrap(), 7);
    assert_eq!(pick_target(&[7], None).unwrap(), 7);
}

#[test]
fn plain_click_leaves_selection_empty_so_the_focused_object_is_used() {
    // AviUtl2 の通常クリックは「フォーカス」だけで、選択一覧は0件になる（実機で確認）。
    assert_eq!(pick_target::<i32>(&[], Some(3)).unwrap(), 3);
}

#[test]
fn nothing_selected_and_nothing_focused_is_an_error() {
    let error = pick_target::<i32>(&[], None).unwrap_err().to_string();
    assert!(error.contains("クリックして選んでください"), "{error}");
}

#[test]
fn multiple_selection_is_rejected_even_with_focus() {
    let error = pick_target(&[1, 2], Some(1)).unwrap_err().to_string();
    assert!(error.contains("1つにしてください"), "{error}");
}
