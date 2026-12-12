use glam::Vec3;
use oxy_doc::sculpt_patch::{Checkpoint, prefix_hash, topology};
use oxy_doc::{AlphaData, Piece, PieceData, SavedStroke, SavedStrokeGroup, SavedStrokes, Scene, format};
use oxy_mesh::{WHITE, primitives};
use oxy_sculpt::alpha::Alpha;
use oxy_sculpt::{AlphaStamp, BrushSettings, Stroke, StrokeRecipe, StrokeSample, Symmetry};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oxybrush-cli")).current_dir(dir).args(args).output().unwrap()
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn rejected(output: Output, expected: &str) {
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains(expected), "{message}");
}

fn piece(name: &str, id: u8) -> PieceData {
    let mut piece = Piece::new(name, primitives::icosphere(2, 1.0)).to_data();
    let order: Vec<u32> = (0..piece.mesh.positions.len() as u32).collect();
    piece.sculpt_checkpoint = Some(Arc::new(Checkpoint {
        id: [id; 32],
        topology: topology(&piece.mesh.triangles, &order),
        prefix: prefix_hash(&[]),
        prefix_len: 0,
        level: None,
        positions: piece.mesh.positions.clone().into(),
        order: order.into(),
        receipts: Vec::new(),
        draft: None,
        versions: Vec::new(),
    }));
    piece
}

fn add_stroke(piece: &mut PieceData, canonical_vertex: u32, change: Vec3, color: Vec3, strength: f32) {
    let checkpoint = piece.sculpt_checkpoint.as_ref().unwrap();
    let vertex = checkpoint.order.iter().position(|&v| v == canonical_vertex).unwrap();
    piece.mesh.positions[vertex] += change * strength;
    if color != Vec3::ZERO {
        if piece.mesh.color.is_empty() {
            piece.mesh.color.resize(piece.mesh.positions.len(), WHITE);
        }
        piece.mesh.color[vertex] += color * strength;
    }
    let saved = piece
        .strokes
        .get_or_insert_with(|| SavedStrokes { vertices: piece.mesh.positions.len() as u32, ..Default::default() });
    saved.strokes.push(SavedStroke {
        brush: "draw".into(),
        made: 42,
        strength,
        vertices: vec![vertex as u32],
        deltas: vec![change],
        colors: if color == Vec3::ZERO { vec![] } else { vec![color] },
        ..Default::default()
    });
}

#[test]
fn cli_diffs_and_merges_checkpoint_forks_without_overwriting_inputs() {
    let dir = std::env::temp_dir().join(format!("oxy-cli-patches-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let save = |scene: &oxy_doc::SceneData, name: &str| format::save(scene, &dir.join(name)).unwrap();
    let load = |name: &str| format::load(&dir.join(name)).unwrap();
    let bytes = |name: &str| std::fs::read(dir.join(name)).unwrap();
    let mut original = Scene::empty().to_data();
    original.pieces = vec![piece("Head", 1), piece("Other", 2)];
    save(&original, "checkpoint.oxb");

    let mut edited = original.clone();
    let head = &mut edited.pieces[0];
    head.name = "Mentor head".into();
    add_stroke(head, 1, Vec3::X * 0.3, -Vec3::Y * 0.5, 0.2);
    let saved = head.strokes.as_mut().unwrap();
    saved.strokes[0].strength = 0.4;
    saved.strokes[0].group = Some(7);
    saved.groups.push(SavedStrokeGroup { id: 7, strength: 0.5, visible: true, ..Default::default() });

    let alpha = Arc::new(Alpha::from_luma16("Mentor stamp", 2, 2, &[18000, 32000, 11000, 23000]).unwrap());
    let mut pen = Stroke::new(BrushSettings::default(), Symmetry::default(), false)
        .with_alpha(Some(AlphaStamp::new(Arc::clone(&alpha))))
        .with_recording();
    let mut mesh = primitives::icosphere(2, 1.0);
    pen.add_sample(&mut mesh, StrokeSample { position: Vec3::Z, normal: Vec3::Z, pressure: 1.0 }, &mut |_, _| {});
    pen.finish(&mut mesh, &mut |_, _| {});
    saved.strokes[0].recipe = pen.take_recipe().unwrap().to_bytes();
    edited.alphas = vec![
        AlphaData {
            name: alpha.name.clone(),
            size: alpha.size,
            data: alpha.data.iter().copied().map(Alpha::quantize_u16).collect(),
        },
        AlphaData { name: "Unused".into(), size: 2, data: vec![25000; 4] },
    ];
    save(&edited, "edited.oxb");
    rejected(run(&dir, &["diff", "checkpoint.oxb", "edited.oxb", "change.oxypatch"]), "--piece");
    let diff = success(run(
        &dir,
        &[
            "diff",
            "checkpoint.oxb",
            "edited.oxb",
            "change.oxypatch",
            "--piece",
            "Mentor head",
            "--name",
            "Critique",
            "--author",
            "Mentor",
        ],
    ));
    assert!(diff.contains("1 stroke(s) on Mentor head"), "{diff}");
    let patch = format::decode_patch(&bytes("change.oxypatch")).unwrap();
    assert_eq!(patch.strokes.strokes[0].strength, 0.2);
    assert_eq!(patch.strokes.strokes[0].vertices, [1]);
    assert_eq!(patch.alphas, [edited.alphas[0].clone()]);
    let asset = |key: oxy_sculpt::recipe::AlphaLookup<'_>| key.matches(&alpha).then(|| Arc::clone(&alpha));
    assert!(StrokeRecipe::from_bytes(&patch.strokes.strokes[0].recipe, &asset).is_ok());

    let mut recipient = original.clone();
    let head = &mut recipient.pieces[0];
    let n = head.mesh.positions.len() as u32;
    head.mesh.positions.reverse();
    for v in head.mesh.triangles.iter_mut().flatten() {
        *v = n - 1 - *v;
    }
    Arc::make_mut(head.sculpt_checkpoint.as_mut().unwrap()).order = (0..n).rev().collect::<Vec<_>>().into();
    add_stroke(head, 1, Vec3::Z * 0.2, -Vec3::X * 0.4, 0.5);
    add_stroke(head, 3, Vec3::Y * 0.3, Vec3::ZERO, 0.25);
    save(&recipient, "recipient.oxb");
    let saved_recipient = load("recipient.oxb");
    let before = bytes("recipient.oxb");
    let preview = success(run(&dir, &["merge", "--preview", "recipient.oxb", "change.oxypatch", "--strength", "50%"]));
    assert!(preview.contains("1 overlapping vertex") && preview.contains("50%"), "{preview}");
    assert!(!dir.join("result.oxb").exists());
    assert_eq!(bytes("recipient.oxb"), before);

    success(run(&dir, &["merge", "recipient.oxb", "change.oxypatch", "result.oxb", "--strength", "50"]));
    let merged = load("result.oxb");
    let head = &merged.pieces[0];
    let vertex = (n - 2) as usize;
    let point = saved_recipient.pieces[0].mesh.positions[vertex] + Vec3::X * 0.03;
    assert!(head.mesh.positions[vertex].distance(point) < 1e-6);
    assert!((head.mesh.color[vertex] - Vec3::new(0.8, 0.95, 1.0)).length() < 1e-6);
    assert_eq!(head.mesh.positions[(n - 4) as usize], saved_recipient.pieces[0].mesh.positions[(n - 4) as usize]);
    assert_eq!(merged.pieces[1], saved_recipient.pieces[1]);
    assert_eq!(merged.alphas, patch.alphas);
    let strokes = head.strokes.as_ref().unwrap();
    assert_eq!(strokes.strokes.len(), 3);
    assert_eq!(strokes.strokes[2].vertices, [n - 2]);
    assert_eq!(strokes.strokes[2].group, Some(strokes.groups[0].id));
    assert_eq!(strokes.groups[0].name, "Critique");
    assert_eq!(strokes.groups[0].strength, 0.5);
    assert_eq!(bytes("recipient.oxb"), before);
    rejected(run(&dir, &["merge", "result.oxb", "change.oxypatch", "--preview"]), "already applied");
    rejected(run(&dir, &["merge", "recipient.oxb", "change.oxypatch", "recipient.oxb"]), "overwrite");
    // A desktop selective receipt also applies when the remaining edits are
    // accepted by the CLI.
    let mut two_strokes = patch.clone();
    let mut second = patch.strokes.strokes[0].clone();
    second.vertices = vec![6];
    second.deltas = vec![Vec3::Y * 0.25];
    second.strength = 1.0;
    second.colors.clear();
    two_strokes.strokes.strokes.push(second);
    let two_file = dir.join("two.oxypatch");
    std::fs::write(&two_file, format::encode_patch(&two_strokes).unwrap()).unwrap();
    let (file, _) = oxy_doc::sculpt_patch::read_patch(&two_file).unwrap();
    let mut partial = merged.clone();
    let checkpoint = Arc::make_mut(partial.pieces[0].sculpt_checkpoint.as_mut().unwrap());
    checkpoint.receipts[0].file = file;
    checkpoint.receipts[0].accepted = Some(vec![0]);
    save(&partial, "partial.oxb");
    let report = success(run(&dir, &["merge", "partial.oxb", "two.oxypatch", "complete.oxb"]));
    assert!(report.contains("1 stroke(s)"), "{report}");
    let completed = load("complete.oxb");
    assert_eq!(completed.pieces[0].mesh.positions[vertex], head.mesh.positions[vertex]);
    assert_eq!(completed.pieces[0].strokes.as_ref().unwrap().strokes.len(), 4);
    rejected(run(&dir, &["merge", "complete.oxb", "two.oxypatch", "--preview"]), "already applied");
    let mut rebuilt = saved_recipient;
    rebuilt.pieces[0].mesh.triangles[0].swap(0, 1);
    save(&rebuilt, "rebuilt.oxb");
    rejected(run(&dir, &["merge", "rebuilt.oxb", "change.oxypatch", "invalid.oxb"]), "topology");
    assert!(!dir.join("invalid.oxb").exists());
    rejected(
        run(&dir, &["diff", "recipient.oxb", "edited.oxb", "invalid.oxypatch", "--piece", "Mentor head"]),
        "first input",
    );
    assert!(!dir.join("invalid.oxypatch").exists());
    std::fs::remove_dir_all(dir).unwrap();
}
