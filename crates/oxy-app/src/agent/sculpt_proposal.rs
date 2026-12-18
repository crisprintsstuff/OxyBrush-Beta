//! Local agent proposals operate on a mesh snapshot and return a patch for review.
use super::*;
use glam::Vec3;
use oxy_doc::sculpt_patch::{Checkpoint, Patch, inverse, scene_scale, validate_displacements};
use oxy_doc::{SavedStroke, SavedStrokes, format};
use oxy_mesh::Mesh;
use oxy_sculpt::{Stroke, Symmetry};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct Proposal {
    mesh: Mesh,
    checkpoint: Arc<Checkpoint>,
    piece: String,
    name: String,
    view: View,
    center: Vec3,
    symmetry: Symmetry,
    commands: Vec<ProposalStroke>,
}

impl Proposal {
    pub(super) fn capture(
        ed: &Editor,
        name: String,
        commands: Vec<ProposalStroke>,
        view: View,
    ) -> Result<Self, String> {
        let (mesh, checkpoint) = ed.patch_proposal_snapshot()?;
        Ok(Self {
            mesh,
            checkpoint,
            piece: ed.scene.active().name.clone(),
            name,
            view,
            center: ed.symmetry_center(),
            symmetry: ed.symmetry(),
            commands,
        })
    }

    pub(super) fn write(self) -> Result<String, String> {
        let output =
            crate::plugins::app_data_dir().ok_or("No local application data directory")?.join("sculpt-patch-proposals");
        self.write_to(output)
    }

    fn write_to(self, dir: PathBuf) -> Result<String, String> {
        let Self { mut mesh, checkpoint, piece, name, view, center, symmetry, commands } = self;
        let scale = scene_scale(&checkpoint);
        let mut strokes = Vec::with_capacity(commands.len());
        let made = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        for (index, command) in commands.iter().enumerate() {
            let stroke = run_stroke(&mut mesh, &view, center, symmetry, scale, command, made)
                .map_err(|error| format!("Proposal stroke {}: {error}", index + 1))?;
            strokes.push(stroke);
        }
        let count = strokes.len();
        let patch = Patch {
            checkpoint: checkpoint.id,
            name,
            author: "Local agent".into(),
            strokes: SavedStrokes { vertices: mesh.vertex_count() as u32, strokes, ..Default::default() }
                .renumbered(&inverse(&checkpoint.order)),
            alphas: Vec::new(),
        };
        validate_displacements(&checkpoint, &patch)?;
        let bytes = format::encode_patch(&patch).map_err(|err| err.to_string())?;
        std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        let path = dir.join(format!("proposal-{}.oxypatch", oxy_mcp::new_token()?));
        oxy_io::write_atomic(&path, &bytes).map_err(|err| err.to_string())?;
        Ok(serde_json::json!({
            "path": path,
            "piece": piece,
            "strokes": count,
            "review": "Open Sculpt patches > Review patch… to preview and apply the proposal."
        })
        .to_string())
    }
}

fn run_stroke(
    mesh: &mut Mesh,
    view: &View,
    center: Vec3,
    symmetry: Symmetry,
    scale: f32,
    command: &ProposalStroke,
    made: u64,
) -> Result<SavedStroke, String> {
    // Keep proposed dabs in proportion to the actual checkpoint surface.
    if !scale.is_finite() || !(scale * 1e-6..=scale * 2.0).contains(&command.radius) {
        return Err("The brush radius is outside this piece’s range".into());
    }
    let samples = build_samples(mesh, view, command.brush, command.space, &command.points, command.pressure)?;
    let before = mesh.positions.clone();
    let settings =
        BrushSettings { kind: command.brush, radius: command.radius, strength: command.strength, ..Default::default() };
    let mut stroke = Stroke::new(settings, symmetry, command.invert)
        .with_symmetry_center(center)
        .with_view(view.forward())
        .with_budget(8.0)
        .with_recording();
    for sample in samples {
        stroke.add_sample(mesh, sample, &mut |_, _| {});
    }
    stroke.finish(mesh, &mut |_, _| {});
    let recipe = stroke.take_recipe().ok_or("Couldn't record the brush path")?;
    let (vertices, deltas): (Vec<_>, Vec<_>) = mesh
        .positions
        .iter()
        .zip(before)
        .enumerate()
        .filter_map(|(v, (&point, before))| {
            let delta = point - before;
            (delta != Vec3::ZERO).then_some((v as u32, delta))
        })
        .unzip();
    if vertices.is_empty() {
        return Err("The brush made no change. Check the mask, radius and path.".into());
    }
    Ok(SavedStroke {
        brush: oxy_sculpt::preset::kind_key(command.brush).into(),
        made,
        strength: 1.0,
        vertices,
        deltas,
        recipe: recipe.to_bytes(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_doc::{Piece, Scene};
    use oxy_mesh::primitives;

    #[test]
    fn local_agent_proposal_preserves_the_project_until_artist_applies() {
        let mut ed = Editor::default();
        ed.scene = Scene::new(Piece::new("Sphere", primitives::icosphere(3, 1.0)));
        ed.canvas = [0.0, 0.0, 800.0, 600.0];
        let bounds = ed.scene.bounds();
        ed.camera.frame(bounds);
        ed.living.enabled = true;
        ed.living.save = true;
        ed.symmetry_mut_for_test().x = false;
        ed.create_sculpt_checkpoint().unwrap();
        let original = ed.scene.active().mesh.positions.clone();
        let revision = ed.history.revision();
        let mut args = serde_json::json!({
            "name": "Agent critique",
            "strokes": [{
                "brush": "Draw", "radius": 0.22, "strength": 0.5, "space": "screen",
                "points": [[380, 300], [394, 300], [408, 301]]
            }]
        });
        let Action::ProposeSculptPatch { name, strokes } = parse_action("propose_sculpt_patch", &args).unwrap() else {
            panic!("proposal action expected")
        };
        args["strokes"][0]["brush"] = "Mask".into();
        assert!(parse_action("propose_sculpt_patch", &args).is_err());
        let proposal = Proposal::capture(&ed, name, strokes, editor_view(&ed)).unwrap();
        let dir = std::env::temp_dir().join(format!("oxy-agent-proposal-{}", oxy_mcp::new_token().unwrap()));
        let report: serde_json::Value = serde_json::from_str(&proposal.write_to(dir.clone()).unwrap()).unwrap();
        let path = PathBuf::from(report["path"].as_str().unwrap());
        let (id, patch) = oxy_doc::sculpt_patch::read_patch(&path).unwrap();
        assert_eq!(patch.author, "Local agent");
        assert_eq!(patch.strokes.strokes.len(), 1);
        assert!(oxy_sculpt::StrokeRecipe::from_bytes(&patch.strokes.strokes[0].recipe, &|_| None).is_ok());
        assert_eq!(ed.history.revision(), revision);
        assert_eq!(ed.scene.active().mesh.positions, original);
        ed.review_sculpt_patch(id, patch.clone()).unwrap();
        assert_ne!(ed.current_patch_preview().unwrap().mesh.positions, original);
        ed.close_patch_review();
        assert_eq!(ed.scene.active().mesh.positions, original);
        assert_eq!(ed.history.revision(), revision);
        ed.review_sculpt_patch(id, patch).unwrap();
        ed.apply_sculpt_patch().unwrap();
        assert_ne!(ed.scene.active().mesh.positions, original);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.positions, original);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
