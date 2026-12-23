use super::tests::wait_preview;
use super::*;
use oxy_mesh::sdf::{
    BlendProfile::{Chamfer, Smooth},
    ReliefEdge,
};

const FIXTURE: &str = "tests/data/relief-edges-v30.oxb";

fn relief_plate() -> Draft {
    let block = |size, center, operation| Primitive::new(Shape::Box { size, degrees: Vec3::ZERO }, center, operation);
    let body = block(Vec3::new(2., 1.4, 0.9), Vec3::ZERO, Operation::Add);
    let stamp = Primitive {
        blend: 0.035,
        relief_edge: Some(ReliefEdge { width: 0.18, profile: Chamfer }),
        ..block(Vec3::new(0.68, 0.74, 0.9), Vec3::new(-0.46, 0., 0.45), Operation::Emboss { height: 0.22 })
    };
    let cutter = block(Vec3::new(0.76, 0.72, 0.88), Vec3::ZERO, Operation::Add);
    let mut d = Draft::new(Vec3::ZERO, vec![body, stamp, cutter], 2.);
    d.groups = vec![
        Group::new(0, 3, Vec3::ZERO),
        Group {
            center: Vec3::new(0.48, 0.12, 0.45),
            degrees: Vec3::Z * 24.,
            scale: 0.9,
            operation: Operation::Engrave { depth: 0.23 },
            blend: 0.09,
            blend_profile: Chamfer,
            relief_edge: Some(ReliefEdge { width: 0.22, profile: Smooth }),
            ..Group::new(2, 1, Vec3::ZERO).with_parent(0)
        },
    ];
    d.styles.shapes[0].color = Some([198, 198, 198]);
    d.styles.shapes[1].color = Some([240, 30, 30]);
    d.styles.groups[1].color = Some([30, 30, 240]);
    d.resolution = 48;
    d
}

#[test]
#[ignore = "regenerates the editable relief fixture"]
fn generate_sdf_relief_fixture() {
    let d = relief_plate();
    let mesh =
        sdf_model::bake_stack_with_styles(None, d.stack(), &d.styles, &[], d.resolution, false).unwrap().unwrap();
    let mut model = SdfModel::new(d.shapes, d.resolution, &mesh).with_styles(d.styles, &mesh);
    model.groups = d.groups;
    let mut piece = Piece::new("Emboss and Engrave", mesh);
    piece.sdf_model = Some(Box::new(model));
    oxy_doc::format::save(&Scene::new(piece).to_data(), std::path::Path::new(FIXTURE)).unwrap();
}

#[test]
fn sdf_relief_edit_update_reopen() {
    let mut ed = Editor::for_tests();
    ed.scene = Scene::from_data(oxy_doc::format::load(std::path::Path::new(FIXTURE)).unwrap()).unwrap();
    let mut expected = relief_plate();
    for pass in 0..=2 {
        let piece = ed.scene.active();
        let model = piece.sdf_model.as_ref().unwrap();
        assert_eq!(model.primitives, expected.shapes);
        assert_eq!(model.groups, expected.groups);
        assert_eq!(model.styles, expected.styles);
        assert!(model.matches(&piece.mesh) && model.matches_baked_colors(&piece.mesh));
        if pass == 2 {
            break;
        }
        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(!draft.copy && draft.target.is_some());
        for d in [draft, &mut expected] {
            if pass == 0 {
                d.shapes[1].relief_edge = Some(ReliefEdge { width: 0.07, profile: Smooth });
            } else {
                d.groups[1].relief_edge = Some(ReliefEdge { width: 0.14, profile: Chamfer });
            }
            d.changed();
        }
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let fresh = sdf_model::bake_stack_with_styles(
            None,
            expected.stack(),
            &expected.styles,
            &[],
            expected.resolution,
            false,
        )
        .unwrap()
        .unwrap();
        assert!(ed.scene.active().mesh.to_data() == fresh.to_data());
        ed.scene =
            Scene::from_data(oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap()).unwrap();
    }
}

#[test]
fn sdf_relief_glb_preserves_secondary_edges() {
    let d = relief_plate();
    let mesh = sdf_model::bake_stack_with_styles(None, d.stack(), &d.styles, &[], 96, false).unwrap().unwrap();
    let path = std::env::temp_dir().join(format!("oxy-relief-{}.glb", std::process::id()));
    oxy_io::export(&mesh, &path).unwrap();
    let glb = oxy_io::import(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let floor = Vec3::new(0.48, 0.12, 0.) + Quat::from_rotation_z(24f32.to_radians()) * Vec3::X * 0.302;
    for (point, z) in
        [(Vec3::NEG_X * 0.46, 0.67), (Vec3::NEG_X * 0.2, 0.57), (Vec3::new(0.48, 0.12, 0.), 0.22), (floor, 0.2924)]
    {
        for m in [&mesh, &glb] {
            let hit = m.raycast(point + Vec3::Z * 2., Vec3::NEG_Z).unwrap();
            assert!((hit.point.z - z).abs() < 0.025, "{point:?} {:?} expected {z}", hit.point);
        }
    }
}
