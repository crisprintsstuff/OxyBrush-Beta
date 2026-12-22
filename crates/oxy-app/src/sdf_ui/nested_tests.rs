use super::tests::wait_preview;
use super::*;
use oxy_mesh::sdf::{ArraySpace, LinearArray};

fn nested_draft() -> Draft {
    let body = Primitive::new(
        Shape::RoundedBox { size: Vec3::new(1.8, 1.2, 0.5), rounding: 0.1, degrees: Vec3::ZERO },
        Vec3::ZERO,
        Operation::Add,
    );
    let hole = Primitive::new(
        Shape::Cylinder { radius: 0.18, height: 1.2, degrees: Vec3::X * 90. },
        Vec3::ZERO,
        Operation::Add,
    )
    .with_local_scale(Vec3::new(1., 1., 1.25));
    let mask = Primitive::new(Shape::Sphere { radius: 0.28 }, Vec3::Z * 0.25, Operation::Add);
    let mut d = Draft::new(Vec3::ZERO, vec![body, hole, mask, Primitive { enabled: false, ..body }], 2.);
    d.groups = vec![
        Group { degrees: Vec3::Z * 18., scale: 1.25, ..Group::new(0, 4, Vec3::ZERO) },
        Group { degrees: Vec3::Z * (-8.), scale: 0.8, ..Group::new(0, 3, Vec3::ZERO).with_parent(0) },
        Group {
            center: Vec3::NEG_X * 0.52,
            operation: Operation::Subtract,
            ..Group::new(1, 1, Vec3::ZERO).with_parent(1).with_array(LinearArray {
                enabled: true,
                count: 2,
                spacing: Vec3::X * 1.04,
                space: ArraySpace::Local,
            })
        },
    ];
    d.styles.shapes[0].color = Some([15, 118, 218]);
    d.styles.shapes[2] = OperandStyle { color: Some([252, 155, 35]), paint_only: true };
    d.styles.groups[2].color = Some([100, 220, 90]);
    d.resolution = 32;
    d
}

#[test]
#[ignore = "regenerates the shared editable SDF fixture"]
fn generate_nested_sdf_fixture() {
    let d = nested_draft();
    let mesh = sdf_model::bake_stack_with_styles(None, d.stack(), &d.styles, &[], 32, false).unwrap().unwrap();
    let mut model = SdfModel::new(d.shapes, 32, &mesh).with_styles(d.styles, &mesh);
    model.groups = d.groups;
    let mut piece = Piece::new("Nested plate", mesh);
    piece.sdf_model = Some(Box::new(model));
    oxy_doc::format::save(&Scene::new(piece).to_data(), std::path::Path::new("tests/data/nested-groups-v29.oxb"))
        .unwrap();
}

#[test]
fn sdf_nested_edit_update_undo_redo_reopen() {
    let mut ed = Editor::for_tests();
    let bytes = include_bytes!("../../tests/data/nested-groups-v29.oxb");
    ed.scene = Scene::from_data(oxy_doc::format::decode(bytes).unwrap()).unwrap();
    let mut expected = nested_draft();
    for pass in 0..=2 {
        let piece = ed.scene.active();
        let model = piece.sdf_model.as_ref().unwrap();
        assert_eq!(model.groups, expected.groups);
        assert_eq!(model.primitives, expected.shapes);
        assert_eq!(model.styles, expected.styles);
        assert!(model.matches(&piece.mesh) && model.matches_baked_colors(&piece.mesh));
        if pass == 2 {
            break;
        }
        let before = model.clone();
        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(draft.target.is_some() && !draft.copy);
        for d in [draft, &mut expected] {
            if pass == 0 {
                d.groups[1].degrees.y += 12.;
            } else {
                d.shapes[1].center.x += 0.035;
            }
            d.changed();
        }
        schedule(&mut ed);
        wait_preview(&mut ed);
        let fresh = sdf_model::bake_stack_with_styles(None, expected.stack(), &expected.styles, &[], 32, false)
            .unwrap()
            .unwrap();
        save_model(&mut ed);
        assert!(ed.scene.active().mesh.to_data() == fresh.to_data());
        ed.undo_scene();
        assert_eq!(ed.scene.active().sdf_model.as_ref(), Some(&before));
        ed.redo_scene();
        assert!(ed.scene.active().mesh.to_data() == fresh.to_data());
        ed.scene =
            Scene::from_data(oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap()).unwrap();
    }
}

#[test]
fn sdf_nested_sibling_edits_keep_styles_and_ancestors() {
    let mut d = nested_draft();
    d.select_group(2);
    let style = d.styles.groups[2];
    assert!(d.move_selection(false));
    assert_eq!(d.groups[2].range(), 2..3);
    assert!(d.styles.shapes[1].paint_only);
    assert_eq!(d.styles.groups[2], style);
    assert!(!d.move_selection(false));
    d.insert_shape(d.shapes[0]);
    assert_eq!(d.groups.iter().map(|g| g.count).collect::<Vec<_>>(), [5, 4, 2]);
    assert_eq!(d.group_for(3), Some(2));
    d.select_shape(2);
    assert!(!d.group_through(3));
    d.select_group(1);
    d.remove_selection();
    assert_eq!(d.groups.len(), 1);
    assert_eq!(d.groups[0].range(), 0..1);
    assert_eq!(d.styles.groups[2], OperandStyle::default());
    assert!(d.stack().valid());
}

#[test]
fn sdf_nested_glb_matches_explicit_reference() {
    let mut d = nested_draft();
    // Both ancestors are exact inverse scales. Flatten only the reference.
    d.groups[0].degrees = Vec3::ZERO;
    d.groups[1].degrees = Vec3::ZERO;
    let path = std::env::temp_dir().join(format!("oxy-nested-{}.glb", std::process::id()));
    let export = |stack, styles: &OperandStyles| {
        let mesh = sdf_model::bake_stack_with_styles(None, stack, styles, &[], 32, false).unwrap().unwrap();
        oxy_io::export(&mesh, &path).unwrap();
        std::fs::read(&path).unwrap()
    };
    let nested = export(d.stack(), &d.styles);
    let mut left = d.shapes[1];
    left.operation = Operation::Subtract;
    left.center = Vec3::NEG_X * 0.52;
    let right = Primitive { center: -left.center, ..left };
    let mut styles = OperandStyles::default();
    styles.shapes[0] = d.styles.shapes[0];
    styles.shapes[1..3].fill(d.styles.groups[2]);
    styles.shapes[3] = d.styles.shapes[2];
    let reference = export(Stack::flat(&[d.shapes[0], left, right, d.shapes[2]]), &styles);
    std::fs::remove_file(path).unwrap();
    assert!(nested == reference);
}

#[test]
fn sdf_group_through_wraps_siblings_without_splitting_or_losing_styles() {
    let mut d = nested_draft();
    d.groups.clear();
    d.styles = OperandStyles::default();
    d.select_shape(1);
    assert!(d.group_through(2));
    d.styles.groups[0].color = Some([23, 61, 93]);
    d.select_shape(0);
    assert!(!d.group_through(1));
    assert!(d.group_through(2));
    assert!(d.group_through(3));
    assert_eq!(d.styles.groups[2].color, Some([23, 61, 93]));
    assert_eq!(d.stack().group_parent(2), Some(1));
    assert_eq!(d.stack().group_parent(1), Some(0));
    assert_eq!(d.stack().group_parent(0), None);
    assert!(!d.group_through(3));
    assert!(d.stack().valid());
}

#[test]
fn sdf_nested_reordering_and_removing_roots_reindexes_descendants() {
    let mut d = nested_draft();
    let original = d.groups.clone();
    d.shapes.push(d.shapes[0]);
    d.groups.push(Group::new(4, 1, Vec3::ZERO));
    d.select_group(0);
    assert!(d.move_selection(false));
    assert_eq!(d.groups.iter().map(|g| g.parent).collect::<Vec<_>>(), [None, None, Some(1), Some(2)]);
    assert!(d.stack().valid());
    d.select_group(0);
    d.remove_selection();
    assert_eq!(d.groups, original);
    assert_eq!(
        try_stack_edit(&mut d, |candidate| {
            candidate.groups[2].parent = Some(0);
            true
        }),
        None
    );
    assert_eq!(d.groups, original);
}
