//! Read and write saved checkpoint forks without going through a window or an agent.
use crate::same_file;
use glam::Vec3;
use oxy_doc::sculpt_patch::{
    Checkpoint, MAX_RECEIPTS, Patch, checkpoint_strokes, overlap_vertices, read_patch, topology,
    validate_displacements, verify_baseline,
};
use oxy_doc::{AlphaData, PieceData, SavedStrokeGroup, SavedStrokes, SceneData, format};
use oxy_mesh::WHITE;
use oxy_sculpt::StrokeRecipe;
use oxy_sculpt::alpha::Alpha;
use oxy_sculpt::recipe::{AlphaLookup, alpha_fingerprint};
use std::path::Path;
use std::sync::Arc;

#[derive(Default)]
struct Options<'a> {
    files: Vec<&'a Path>,
    piece: Option<&'a str>,
    name: Option<&'a str>,
    author: Option<&'a str>,
    strength: Option<&'a str>,
    preview: bool,
}

pub(super) fn run(command: &str, args: &[String]) -> Result<String, String> {
    if matches!(args, [help] if help == "--help" || help == "-h") {
        return Ok(crate::USAGE.into());
    }
    let mut options = Options::default();
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(arg) = args.next() {
        let slot = match arg {
            "--piece" => &mut options.piece,
            "--name" if command == "diff" => &mut options.name,
            "--author" if command == "diff" => &mut options.author,
            "--strength" if command == "merge" => &mut options.strength,
            "--preview" if command == "merge" && !options.preview => {
                options.preview = true;
                continue;
            }
            "--" => {
                options.files.extend(args.map(Path::new));
                break;
            }
            path if !path.starts_with("--") => {
                options.files.push(Path::new(path));
                continue;
            }
            _ => return Err(format!("unknown {command} option `{arg}` (see usage)")),
        };
        if slot.is_some() {
            return Err(format!("{arg} was supplied more than once"));
        }
        *slot = Some(
            args.next_if(|value| !value.is_empty() && !value.starts_with("--"))
                .ok_or_else(|| format!("{arg} needs a value"))?,
        );
    }

    match (command, options.files.as_slice(), options.preview) {
        ("diff", [base, edited, out], false) => diff(base, edited, out, &options),
        ("merge", [target, patch], true) => merge(target, patch, None, &options),
        ("merge", [target, patch, out], false) => merge(target, patch, Some(out), &options),
        ("diff", _, _) => {
            Err("diff takes a checkpoint project, an edited project, and a patch output (see usage)".into())
        }
        _ => Err("merge takes a project and a patch, plus either an output project or --preview (see usage)".into()),
    }
}

fn select_piece(scene: &SceneData, name: Option<&str>, matches: impl Fn(&Checkpoint) -> bool) -> Result<usize, String> {
    let mut eligible = scene.pieces.iter().enumerate().filter(|(_, piece)| {
        name.is_none_or(|name| name == piece.name) && piece.sculpt_checkpoint.as_deref().is_some_and(&matches)
    });
    let (index, _) = eligible.next().ok_or("No piece matches the requested sculpt checkpoint")?;
    if eligible.next().is_some() {
        return Err("Several pieces match. Use --piece with a unique piece name.".into());
    }
    Ok(index)
}

fn matching_checkpoint(piece: &PieceData) -> Result<(&Checkpoint, SavedStrokes), String> {
    let c = piece.sculpt_checkpoint.as_deref().ok_or("This piece has no checkpoint")?;
    if !piece.visible || piece.link.is_some() || piece.multires.is_some() || piece.spheres.is_some() {
        return Err("Use a visible, editable single-level piece".into());
    }
    let points = piece.mesh.positions.len();
    if !c.valid() || c.order.len() != points || topology(&piece.mesh.triangles, &c.order) != c.topology {
        return Err("The mesh topology no longer matches the sculpt checkpoint".into());
    }
    let saved = piece.strokes.clone().unwrap_or_else(|| SavedStrokes { vertices: points as u32, ..Default::default() });
    let local = checkpoint_strokes(saved, &c.order);
    verify_baseline(&piece.mesh.positions, c, &local)?;
    Ok((c, local))
}

fn load_project(path: &Path) -> Result<SceneData, String> {
    check_extension(path, format::EXTENSION)?;
    format::load(path).map_err(|err| format!("{}: {err}", path.display()))
}

fn check_extension(path: &Path, ext: &str) -> Result<(), String> {
    if path.extension().and_then(|part| part.to_str()).is_some_and(|part| part.eq_ignore_ascii_case(ext)) {
        Ok(())
    } else {
        Err(format!("Expected a .{ext} filename for {}", path.display()))
    }
}

fn check_output(out: &Path, ext: &str, inputs: &[&Path]) -> Result<(), String> {
    check_extension(out, ext)?;
    if let Some(input) = inputs.iter().find(|input| same_file(out, input)) {
        return Err(format!("refusing to overwrite the input file {}", input.display()));
    }
    Ok(())
}

fn create_parent(out: &Path) -> Result<(), String> {
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    Ok(())
}

fn diff(base: &Path, edited: &Path, out: &Path, options: &Options<'_>) -> Result<String, String> {
    check_output(out, "oxypatch", &[base, edited])?;
    let original = load_project(base)?;
    let edited = load_project(edited)?;
    let contains_origin = |point: &Checkpoint| {
        original.pieces.iter().any(|piece| piece.sculpt_checkpoint.as_ref().is_some_and(|c| c.id == point.id))
    };
    let index = select_piece(&edited, options.piece, contains_origin)?;
    let piece = &edited.pieces[index];
    let (checkpoint, mut strokes) = matching_checkpoint(piece)?;
    let origin = &original.pieces[select_piece(&original, None, |c| c.id == checkpoint.id)?];
    let (base_checkpoint, base_strokes) = matching_checkpoint(origin)?;
    if base_checkpoint.topology != checkpoint.topology
        || base_checkpoint.prefix_len != checkpoint.prefix_len
        || base_checkpoint.prefix != checkpoint.prefix
        || base_checkpoint.positions != checkpoint.positions
    {
        return Err("The projects have different checkpoint data".into());
    }
    if base_strokes.strokes.len() != checkpoint.prefix_len as usize {
        return Err("Use the project saved at the shared checkpoint as diff’s first input".into());
    }

    strokes.strokes.drain(..checkpoint.prefix_len as usize);
    let total = strokes.strokes.len();
    strokes.strokes.retain(|stroke| stroke.strength > 0.0 && !stroke.vertices.is_empty());
    let count = strokes.strokes.len();
    if count == 0 {
        return Err("The edited project has no saved editable strokes after the checkpoint".into());
    }
    let alphas = used_project_alphas(&strokes, edited.alphas);
    let name = options.name.unwrap_or("Sculpt patch").trim().to_string();
    let patch = Patch {
        checkpoint: checkpoint.id,
        name,
        author: options.author.unwrap_or_default().trim().into(),
        strokes,
        alphas,
    };
    validate_patch(checkpoint, &patch)?;
    let bytes = format::encode_patch(&patch).map_err(|err| err.to_string())?;
    create_parent(out)?;
    oxy_io::write_atomic(out, &bytes).map_err(|err| format!("{}: {err}", out.display()))?;
    Ok(format!("Wrote {} with {count} stroke(s) on {} ({} skipped)", out.display(), piece.name, total - count))
}

fn used_project_alphas(strokes: &SavedStrokes, alphas: Vec<AlphaData>) -> Vec<AlphaData> {
    if alphas.is_empty() {
        return alphas;
    }
    // Built-ins are already available when the patch is opened. Only embed
    // custom images used by an included recipe, without running that recipe.
    let images: Vec<_> = alphas
        .iter()
        .map(|alpha| {
            Arc::new(Alpha {
                name: alpha.name.clone(),
                size: alpha.size,
                data: alpha.data.iter().map(|&pixel| pixel as f32 / 65535.0).collect(),
            })
        })
        .collect();
    let mut by_pixels = std::collections::HashMap::new();
    for image in &images {
        by_pixels.entry((image.size, alpha_fingerprint(image))).or_insert(image);
    }
    let find = |key: AlphaLookup<'_>| match key {
        AlphaLookup::Content { size, id } => by_pixels.get(&(size, id)).map(|image| Arc::clone(image)),
        AlphaLookup::Legacy { .. } => images.iter().find(|alpha| key.matches(alpha)).cloned(),
    };
    let used: std::collections::HashSet<_> = strokes
        .strokes
        .iter()
        .filter(|stroke| !StrokeRecipe::is_vdm_encoding(&stroke.recipe))
        .filter_map(|stroke| StrokeRecipe::from_bytes(&stroke.recipe, &find).ok()?.alpha)
        .map(|stamp| Arc::as_ptr(&stamp.alpha))
        .collect();
    alphas
        .into_iter()
        .zip(images)
        .filter_map(|(alpha, image)| used.contains(&Arc::as_ptr(&image)).then_some(alpha))
        .collect()
}

fn merge(target: &Path, path: &Path, out: Option<&Path>, options: &Options<'_>) -> Result<String, String> {
    check_extension(path, "oxypatch")?;
    if let Some(out) = out {
        check_output(out, format::EXTENSION, &[target, path])?;
    }
    let strength = options.strength.map_or(Ok(100.0), |text| {
        text.trim_end_matches('%').parse::<f32>().map_err(|_| "--strength needs a percentage from 0 to 150")
    })?;
    if !(0.0..=150.0).contains(&strength) {
        return Err("--strength needs a percentage from 0 to 150".into());
    }
    let (id, mut patch) = read_patch(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let mut scene = load_project(target)?;
    let index = select_piece(&scene, options.piece, |c| c.id == patch.checkpoint)?;
    let piece = &mut scene.pieces[index];
    let (c, local) = matching_checkpoint(piece)?;
    if patch.strokes.vertices as usize != c.positions.len() {
        return Err("The patch has a different checkpoint vertex count".into());
    }
    let accepted = c.accepted_strokes(id, patch.strokes.strokes.len(), |group| has_group(piece, group));
    let remaining: Vec<_> =
        accepted.iter().enumerate().filter_map(|(i, accepted)| (!accepted).then_some(i as u32)).collect();
    if remaining.is_empty() {
        return Err("This sculpt patch is already applied".into());
    }
    validate_patch(c, &patch)?;
    let mut applied = accepted.iter();
    patch.strokes.strokes.retain(|_| !applied.next().unwrap());
    let selection = (remaining.len() != accepted.len()).then_some(remaining);
    let overlap = overlap_vertices(&local.strokes[c.prefix_len as usize..], &patch.strokes.strokes).len();
    let count = patch.strokes.strokes.len();
    let point_word = if overlap == 1 { "vertex" } else { "vertices" };
    let mut title = format!("“{}”", patch.name);
    if !patch.author.is_empty() {
        title += &format!(" by {}", patch.author);
    }
    let report =
        format!("{title} on {} at {strength}% · {count} stroke(s) · {overlap} overlapping {point_word}", piece.name);
    let Some(out) = out else { return Ok(report) };
    apply(piece, id, selection, patch, strength / 100.0, &mut scene.alphas)?;
    create_parent(out)?;
    format::save(&scene, out).map_err(|err| format!("{}: {err}", out.display()))?;
    Ok(format!("Wrote {} · {report}", out.display()))
}

fn validate_patch(c: &Checkpoint, patch: &Patch) -> Result<(), String> {
    for stroke in &patch.strokes.strokes {
        if oxy_sculpt::preset::kind_from_key(&stroke.brush).is_none() {
            return Err(format!("This version does not recognize the {} brush in the patch", stroke.brush));
        }
    }
    validate_displacements(c, patch)
}

fn has_group(piece: &PieceData, group: u32) -> bool {
    piece.strokes.as_ref().is_some_and(|s| s.groups.iter().any(|g| g.id == group))
}

fn apply(
    piece: &mut PieceData,
    id: [u8; 32],
    accepted: Option<Vec<u32>>,
    patch: Patch,
    strength: f32,
    alphas: &mut Vec<AlphaData>,
) -> Result<(), String> {
    let checkpoint = piece.sculpt_checkpoint.as_ref().expect("validated checkpoint");
    let mut receipts = checkpoint.receipts.clone();
    receipts.retain(|receipt| has_group(piece, receipt.group));
    if receipts.len() >= MAX_RECEIPTS {
        return Err("This checkpoint has reached its imported patch limit".into());
    }

    let mut incoming = patch.strokes.renumbered(&checkpoint.order);
    let saved = piece.strokes.get_or_insert_with(|| SavedStrokes { vertices: incoming.vertices, ..Default::default() });
    let group = saved
        .groups
        .iter()
        .map(|g| g.id)
        .chain(saved.parts.iter().map(|p| p.group))
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("This project has no spare stroke group IDs")?;

    let mesh = &mut piece.mesh;
    for stroke in &mut incoming.strokes {
        stroke.group = Some(group);
        let factor = strength * stroke.strength;
        if factor == 0.0 {
            continue;
        }
        if mesh.color.is_empty() && !stroke.colors.is_empty() {
            mesh.color.resize(mesh.positions.len(), WHITE);
        }
        for (index, (&vertex, &change)) in stroke.vertices.iter().zip(&stroke.deltas).enumerate() {
            let point = &mut mesh.positions[vertex as usize];
            *point += change * factor;
            if !point.is_finite() {
                return Err("The merge produced a non-finite point".into());
            }
            if let Some(color) = stroke.colors.get(index) {
                let point = &mut mesh.color[vertex as usize];
                *point = (*point + *color * factor).clamp(Vec3::ZERO, WHITE);
            }
        }
    }
    saved.strokes.extend(incoming.strokes);
    saved.groups.push(SavedStrokeGroup { id: group, name: patch.name, strength, visible: true, resolution: None });
    receipts.push(oxy_doc::sculpt_patch::Receipt { file: id, group, accepted });
    let checkpoint = Arc::make_mut(piece.sculpt_checkpoint.as_mut().expect("validated checkpoint"));
    checkpoint.receipts = receipts;
    if checkpoint.draft.as_ref().is_some_and(|draft| draft.file == id) {
        checkpoint.draft = None;
    }
    for alpha in patch.alphas {
        if !alphas.contains(&alpha) {
            alphas.push(alpha);
        }
    }
    Ok(())
}
