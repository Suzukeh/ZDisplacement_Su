use depth_map_core::core::SourceSnapshot;

fn source() -> SourceSnapshot {
    SourceSnapshot {
        scene_id: 0,
        object_id: 41,
        name: "入力".into(),
        layer: 1,
        start: 10,
        end: 19,
        fps_num: 30000,
        fps_den: 1001,
        alias: "[0]\nframe=10,19\n再生速度=100".into(),
        apply_effects: true,
    }
}

#[test]
fn input_changes_require_ui_reanalysis_without_mutating_original_timing() {
    let saved = source();
    let mut edited = saved.clone();
    edited.alias = edited.alias.replace("速度=100", "速度=200");
    assert!(saved.needs_reanalysis(&edited));
    assert_eq!((saved.start, saved.end), (10, 19));
    assert!(!saved.needs_reanalysis(&saved));
}

#[test]
fn transient_object_id_does_not_make_reopened_project_stale() {
    let saved = source();
    let mut reopened = saved.clone();
    reopened.object_id = 200;
    assert!(!saved.needs_reanalysis(&reopened));
}
