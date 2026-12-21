use super::tests::wait_preview;
use super::*;
use oxy_mesh::sdf::{ArraySpace, LinearArray};

fn fixture_draft() -> Draft {
    let local = LinearArray { enabled: true, count: 2, spacing: Vec3::X * 0.84, space: ArraySpace::Local };
    let block = Primitive::new(
        Shape::RoundedBox { size: Vec3::new(0.58, 0.48, 0.28), rounding: 0.06, degrees: Vec3::Z * 12.0 },
        Vec3::X * -0.24,
        Operation::Add,
    )
    .with_local_scale(Vec3::new(1.0, 0.85, 1.15))
    .with_array(local);
    let hole = Primitive::new(
        Shape::Cylinder { radius: 0.11, height: 0.8, degrees: Vec3::X * 90.0 },
        block.center,
        Operation::Subtract,
    )
    .with_array(LinearArray { space: ArraySpace::World, spacing: Vec3::X * 0.84, ..local });
    let group = Group {
        center: Vec3::new(-0.4, 0.48, 0.0),
        degrees: Vec3::Z * -12.0,
        scale: 1.25,
        ..Group::new(0, 2, block.center).with_array(LinearArray { spacing: Vec3::NEG_Y * 0.95, ..local })
    };
    let mask = Primitive::new(Shape::Sphere { radius: 0.36 }, group.center, Operation::Add);
    let other = Primitive::new(Shape::Sphere { radius: 0.14 }, Vec3::new(0.9, -0.48, 0.0), Operation::Add)
        .with_array(LinearArray { count: 1, ..local });
    let disabled = Primitive { enabled: false, ..mask }.with_array(LinearArray { enabled: false, count: 16, ..local });
    let mut draft = Draft::new(Vec3::ZERO, vec![block, hole, mask, other, disabled], 2.0);
    draft.groups.push(group);
    draft.styles.groups[0].color = Some([30, 120, 225]);
    draft.styles.shapes[2] = OperandStyle { color: Some([242, 110, 25]), paint_only: true };
    draft.styles.shapes[3].color = Some([60, 210, 100]);
    draft.styles.shapes[4].color = Some([120, 80, 180]);
    draft.resolution = 32;
    draft
}

#[test]
fn sdf_array_updates_preserve_the_source_recipe_and_generated_mesh() {
    let mut ed = Editor::for_tests();
    let bytes = include_bytes!("../../tests/data/linear-array-v27.oxb");
    ed.scene = Scene::from_data(oxy_doc::format::decode(bytes).unwrap()).unwrap();
    let mut expected = fixture_draft();
    for i in 0..=5 {
        assert_eq!(ed.scene.pieces.len(), 1);
        let piece = ed.scene.active();
        let model = piece.sdf_model.as_ref().unwrap();
        let regenerated = sdf_model::bake_stack_with_styles(None, expected.stack(), &expected.styles, &[], 32, false)
            .unwrap()
            .unwrap();
        // The fixture can come from another platform. Compare its contour
        // within rounding tolerance and check the saved digests exactly below.
        assert_eq!(piece.mesh.triangle_count(), regenerated.triangle_count());
        assert_eq!(piece.mesh.vertex_count(), regenerated.vertex_count());
        for (&point, &color) in piece.mesh.positions.iter().zip(&piece.mesh.color) {
            assert!(
                regenerated
                    .positions
                    .iter()
                    .zip(&regenerated.color)
                    .any(|(&q, &c)| { q.distance_squared(point) < 1e-10 && c.distance_squared(color) < 1e-8 })
            );
        }
        assert_eq!(model.primitives, expected.shapes);
        assert_eq!(model.groups, expected.groups);
        assert_eq!(model.styles, expected.styles);
        assert!(model.matches(&piece.mesh) && model.matches_baked_colors(&piece.mesh));
        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(draft.target.is_some() && !draft.copy);
        assert_eq!(draft.shapes, expected.shapes);
        assert_eq!(draft.groups, expected.groups);
        assert_eq!(draft.styles, expected.styles);
        if i == 5 {
            break;
        }
        for d in [draft, &mut expected] {
            match i {
                0 => d.shapes[0].center.z += 0.04,
                1 => d.groups[0].degrees.y += 15.0,
                2 => d.styles.groups[0].color = Some([18, 210, 140]),
                3 => d.shapes[1].operation = Operation::Push { clearance: 0.04 },
                _ => d.shapes[3].center.y += 0.15,
            }
            d.changed();
        }
        schedule(&mut ed);
        wait_preview(&mut ed);
        let preview = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        save_model(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), preview);
        let bytes = oxy_doc::format::encode(&ed.scene.to_data());
        ed.scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
    }
}

#[test]
fn sdf_array_glb_matches_consecutive_duplicates() {
    let draft = fixture_draft();
    let mut rows = draft.shapes.clone();
    let mut g = draft.groups[0];
    let rise = g.rotation() * g.array.take().unwrap().spacing;
    let step = Vec3::X * 0.84;
    let block_step = (g.rotation() * rows[0].shape.rotation()) * step;
    for row in &mut rows {
        row.array = None;
    }
    let shifted = |p: Primitive, world_step: Vec3| Primitive {
        center: p.center + g.rotation().conjugate() * world_step / g.scale,
        ..p
    };
    let pair = [rows[0], shifted(rows[0], block_step), rows[1], shifted(rows[1], step)];
    let explicit = [&pair[..], &pair[..], &rows[2..]].concat();
    g.count = 4;
    let groups = [g, Group { start: 4, center: g.center + rise, ..g }];
    let mut styles = OperandStyles::default();
    styles.groups[..2].fill(draft.styles.groups[0]);
    styles.shapes[8..11].copy_from_slice(&draft.styles.shapes[2..5]);
    let path = std::env::temp_dir().join(format!("oxy-arrays-{}.glb", std::process::id()));
    let export = |stack, styles: &OperandStyles| {
        let mesh = sdf_model::bake_stack_with_styles(None, stack, styles, &[], 32, false).unwrap().unwrap();
        oxy_io::export(&mesh, &path).unwrap();
        std::fs::read(&path).unwrap()
    };
    let a = export(draft.stack(), &draft.styles);
    let b = export(Stack { primitives: &explicit, groups: &groups }, &styles);
    std::fs::remove_file(path).unwrap();
    assert_eq!(a.len(), b.len());
    assert!(a == b);
}

#[test]
fn sdf_array_invalid_save_leaves_the_existing_project_untouched() {
    let bytes = include_bytes!("../../tests/data/linear-array-v27.oxb");
    let mut data = oxy_doc::format::decode(bytes).unwrap();
    let model = data.pieces[0].sdf_model.as_mut().unwrap();
    model.groups[0].array.as_mut().unwrap().count = 4;
    let path = std::env::temp_dir().join(format!("oxy-invalid-array-{}.oxb", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    assert!(oxy_doc::format::save(&data, &path).is_err());
    assert!(std::fs::read(&path).unwrap() == bytes);
    std::fs::remove_file(path).unwrap();
}
