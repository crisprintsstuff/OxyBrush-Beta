use super::tests::wait_preview;
use super::*;
use std::path::Path;

const FIXTURE: &str = "tests/data/smoothing-v31.oxb";

#[test]
#[ignore = "regenerates the editable smoothing fixture"]
fn generate_sdf_smoothing_fixture() {
    let shapes = vec![
        Primitive::new(
            Shape::ChamferedBox { size: Vec3::new(2., 1.3, 0.6), width: 0.14, degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        ),
        Primitive::new(Shape::Sphere { radius: 0.42 }, Vec3::new(-0.45, 0., 0.24), Operation::Add),
        Primitive::new(
            Shape::Cylinder { radius: 0.25, height: 1.4, degrees: Vec3::X * 90. },
            Vec3::X * 0.45,
            Operation::Subtract,
        ),
    ];
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([48, 117, 210]);
    styles.shapes[1].color = Some([243, 160, 39]);
    styles.shapes[2].color = Some([185, 53, 89]);
    let options = BakeOptions { smooth_passes: 2 };
    let mesh =
        sdf_model::bake_stack_with_styles_and_options(None, Stack::flat(&shapes), &styles, &[], 40, false, options)
            .unwrap()
            .unwrap();
    let mut model = SdfModel::new(shapes, 40, &mesh).with_styles(styles, &mesh);
    model.bake_options = options;
    let mut piece = Piece::new("Smoothed plate", mesh);
    piece.sdf_model = Some(Box::new(model));
    oxy_doc::format::save(&Scene::new(piece).to_data(), Path::new(FIXTURE)).unwrap();
}

#[test]
fn sdf_smoothing_edit_rebake_and_reopen() {
    let mut ed = Editor::for_tests();
    ed.scene = Scene::from_data(oxy_doc::format::load(Path::new(FIXTURE)).unwrap()).unwrap();
    for passes in [2, 4, 0] {
        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(!draft.copy && draft.target.is_some());
        assert_eq!(draft.bake_options.smooth_passes, if passes == 0 { 4 } else { 2 });
        draft.shapes[1].center.y += 0.02;
        draft.bake_options.smooth_passes = passes;
        draft.changed();
        let mesh = sdf_model::bake_stack_with_styles_and_options(
            None,
            draft.stack(),
            &draft.styles,
            &[],
            draft.resolution,
            false,
            draft.bake_options,
        )
        .unwrap()
        .unwrap();
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        assert!(ed.scene.active().mesh.to_data() == mesh.to_data());
        ed.scene =
            Scene::from_data(oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap()).unwrap();
        let piece = ed.scene.active();
        let saved = piece.sdf_model.as_ref().unwrap();
        assert_eq!(saved.bake_options.smooth_passes, passes);
        assert!(saved.matches(&piece.mesh) && saved.matches_baked_colors(&piece.mesh));
    }
}
