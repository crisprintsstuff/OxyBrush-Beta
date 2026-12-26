use super::tests::wait_preview;
use super::*;
use oxy_mesh::sdf::{
    BlendProfile,
    ColorBlendMode::{Continuous, Legacy},
};
use std::path::Path;

const FILES: [(&str, ColorBlendMode); 2] = [
    ("tests/data/boolean-colors-legacy-v29.oxb", Legacy),
    ("tests/data/boolean-colors-continuous-v32.oxb", Continuous),
];

#[test]
#[ignore = "regenerates both editable color comparisons"]
fn generate_sdf_color_fixtures() {
    let sphere = |x, y, r| Primitive::new(Shape::Sphere { radius: r }, Vec3::new(x, y, 0.), Operation::Add);
    let shapes = vec![
        sphere(-0.48, 0., 0.69),
        Primitive { blend: 0.42, ..sphere(0.38, 0., 0.63) },
        sphere(0., 0.55, 0.57),
        Primitive {
            blend: 0.1,
            ..Primitive::new(Shape::Sphere { radius: 0.24 }, Vec3::new(-0.5, 0., 0.65), Operation::Add)
        },
    ];
    let groups = vec![
        Group::new(0, 3, Vec3::ZERO),
        Group { blend: 0.38, blend_profile: BlendProfile::Chamfer, ..Group::new(2, 1, Vec3::ZERO).with_parent(0) },
    ];
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([242, 47, 21]);
    styles.shapes[1].color = Some([31, 106, 247]);
    styles.groups[1].color = Some([23, 220, 85]);
    styles.shapes[3] = OperandStyle { color: Some([255, 215, 65]), paint_only: true };
    for (path, mode) in FILES {
        let stack = Stack { primitives: &shapes, groups: &groups };
        let mesh = sdf_model::bake_stack_with_appearance(
            None,
            stack,
            styles.appearance(mode),
            &[],
            40,
            false,
            BakeOptions::default(),
        )
        .unwrap()
        .unwrap();
        let mut model = SdfModel::new(shapes.clone(), 40, &mesh).with_styles(styles, &mesh).with_color_blend_mode(mode);
        model.groups = groups.clone();
        let mut piece = Piece::new("Color joins", mesh);
        piece.sdf_model = Some(Box::new(model));
        oxy_doc::format::save(&Scene::new(piece).to_data(), Path::new(path)).unwrap();
    }
}

#[test]
fn sdf_color_modes_round_trip_and_rebake_in_place() {
    let mut ed = Editor::for_tests();
    open_new(&mut ed);
    assert_eq!(ed.sdf_draft.as_ref().unwrap().color_blend_mode, Continuous);
    wait_preview(&mut ed);
    let mut ed = Editor::for_tests();
    let load = |i: usize| Scene::from_data(oxy_doc::format::load(Path::new(FILES[i].0)).unwrap()).unwrap();
    ed.scene = load(0);
    let other = load(1);
    assert_eq!(ed.scene.active().mesh.positions, other.active().mesh.positions);
    assert_eq!(ed.scene.active().mesh.triangles, other.active().mesh.triangles);
    assert_ne!(ed.scene.active().mesh.color, other.active().mesh.color);
    assert_eq!(other.active().sdf_model.as_ref().unwrap().color_blend_mode, Continuous);
    for (old, new, passes) in [(Legacy, Continuous, 0), (Continuous, Continuous, 2), (Continuous, Legacy, 2)] {
        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert_eq!(draft.color_blend_mode, old);
        assert!(draft.target.is_some() && !draft.copy);
        draft.color_blend_mode = new;
        draft.bake_options.smooth_passes = passes;
        if old == new {
            draft.shapes[1].center.x += 0.05;
        }
        draft.changed();
        let expected = sdf_model::bake_stack_with_appearance(
            None,
            draft.stack(),
            draft.styles.appearance(new),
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
        assert!(expected.to_data() == ed.scene.active().mesh.to_data());
        ed.scene =
            Scene::from_data(oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap()).unwrap();
        let piece = ed.scene.active();
        let model = piece.sdf_model.as_ref().unwrap();
        assert!(model.matches(&piece.mesh) && model.matches_baked_colors(&piece.mesh));
        assert_eq!(model.bake_options.smooth_passes, passes);
        assert_eq!(model.color_blend_mode, new);
    }
}
