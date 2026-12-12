//! Project recorded dabs near their original positions on a rebuilt checkpoint fork.
use super::*;
use oxy_sculpt::{RecipeEvent, StrokeSample};

pub(crate) struct ReplayResult {
    pub document: u64,
    pub piece: u64,
    pub revision: u64,
    pub versions: [u64; 3],
    pub id: [u8; 32],
    pub patch: Patch,
    pub source: Arc<Patch>,
    pub draft: Option<Arc<ReviewDraft>>,
    pub indices: Vec<u32>,
    pub already_accepted: usize,
    pub(super) skipped: Vec<Skipped>,
}

pub(super) struct Skipped {
    pub(super) stroke: usize,
    pub(super) brush: String,
    pub(super) reason: &'static str,
}

impl Skipped {
    pub(super) fn can_place(&self) -> bool {
        matches!(self.reason, MISSED_SURFACE | NO_CHANGE)
    }
}

const MISSED_SURFACE: &str = "A sample missed the surface or had an ambiguous hit";
const NO_CHANGE: &str = "The projected brush made no change";

// A patch can come from any file. Bound work independently of the serialized
// dab caps and reject pathological parameters before calling the brush engine.
const MAX_SAMPLES: usize = 50_000;
const MAX_DABS: u32 = 50_000;
const MAX_SEGMENT_DABS: u32 = 256;
const MAX_CHANGED_VERTICES: usize = 2_000_000;

pub(super) fn project(
    mut result: ReplayResult,
    mut mesh: Mesh,
    scale: f32,
    alphas: Vec<Arc<Alpha>>,
) -> Result<ReplayResult, String> {
    let packed_alphas = patch_alphas(&result.patch);
    let find = |query: AlphaLookup| packed_alphas.iter().chain(&alphas).find(|a| query.matches(a)).cloned();
    let mut samples_left = MAX_SAMPLES;
    let mut dabs_left = MAX_DABS;
    let mut changed = 0;
    let baseline = &SurfaceChange { vertices: Vec::new(), deltas: Vec::new(), colors: Vec::new(), applied: 0.0 };
    let mut strokes = Vec::new();
    let indices = std::mem::take(&mut result.indices);
    for (index, mut stroke) in indices.into_iter().zip(std::mem::take(&mut result.patch.strokes.strokes)) {
        let projected = (|| {
            if stroke.strength == 0.0 {
                return Err("Zero strength");
            }
            let mut recipe =
                StrokeRecipe::from_bytes(&stroke.recipe, &find).map_err(|_| "No readable stroke recipe")?;
            if !(recipe.settings.kind.uses_gravity() || recipe.settings.kind == BrushKind::Paint)
                || oxy_sculpt::preset::kind_from_key(&stroke.brush) != Some(recipe.settings.kind)
            {
                return Err("This brush cannot be replayed on a rebuilt surface");
            }
            if let Some(draft) = &result.draft
                && let Ok(row) = draft.placements.binary_search_by_key(&index, |placement| placement.stroke)
            {
                move_recipe(&mut recipe, draft.placements[row])?;
            }
            let samples = recipe.events.len();
            samples_left = samples_left.checked_sub(samples).ok_or("Replay sample budget exceeded")?;
            let dabs = project_recipe(&mut recipe, &mesh, scale)?;
            dabs_left = dabs_left.checked_sub(dabs).ok_or("Replay dab budget exceeded")?;
            let change = resculpt(&mut mesh, baseline, &[], stroke.strength, &recipe, &mut |_, _| {});
            if change.vertices.is_empty() {
                return Err(NO_CHANGE);
            }
            stroke.vertices = change.vertices;
            stroke.deltas = change.deltas;
            stroke.colors = change.colors;
            stroke.recipe = recipe.to_bytes();
            Ok(())
        })();
        if let Err(reason) = projected {
            result.skipped.push(Skipped { stroke: index as usize + 1, brush: stroke.brush, reason });
            continue;
        }
        changed += stroke.vertices.len();
        if changed > MAX_CHANGED_VERTICES
            || stroke.deltas.iter().any(|d| !d.is_finite() || d.abs().max_element() * stroke.strength > scale * 10.0)
            || stroke.colors.iter().any(|d| !d.is_finite())
        {
            return Err("The reprojected changes exceed this piece’s replay limits".into());
        }
        result.indices.push(index);
        strokes.push(stroke);
    }
    result.patch.strokes.strokes = strokes;
    result.patch.strokes.vertices = mesh.vertex_count() as u32;
    Ok(result)
}

fn move_recipe(recipe: &mut StrokeRecipe, placement: StrokePlacement) -> Result<(), &'static str> {
    let surface_sample = |event: &RecipeEvent| match *event {
        RecipeEvent::Sample { sample, .. } | RecipeEvent::Stamp { sample, .. } => Some(sample),
        RecipeEvent::Modulation { .. } => None,
    };
    let anchor = recipe.events.iter().find_map(surface_sample).ok_or("No brush samples to place")?;
    let old_normal = anchor.normal.try_normalize().ok_or("The brush path has no starting normal")?;
    let turn = glam::Quat::from_rotation_arc(old_normal, placement.normal.normalize());
    recipe.view = turn * recipe.view;
    for event in &mut recipe.events {
        if let RecipeEvent::Sample { sample, .. } | RecipeEvent::Stamp { sample, .. } = event {
            sample.position = placement.position + turn * (sample.position - anchor.position);
            sample.normal = turn * sample.normal;
        }
    }
    if let Some(stamp) = &mut recipe.vdm {
        stamp.up = turn * stamp.up;
    }
    Ok(())
}

fn project_recipe(recipe: &mut StrokeRecipe, mesh: &Mesh, scale: f32) -> Result<u32, &'static str> {
    let settings = recipe.settings;
    if !(scale * 1e-6..=scale * 4.0).contains(&settings.radius)
        || !(1e-4..=10.0).contains(&settings.spacing)
        || !(-8.0..=8.0).contains(&settings.strength)
        || !(-1.0..=1.0).contains(&settings.gravity)
        || !(0.0..=1.0).contains(&settings.auto_smooth)
        || !(0.0..=1.0).contains(&settings.crease_pinch)
        || !(0.0..=32.0).contains(&settings.noise_scale)
        || recipe.symmetry.radial > 64
    {
        return Err("Brush settings exceed replay limits");
    }
    let reach = (settings.radius * 0.75).clamp(scale * 0.002, scale * 0.04);
    let nominal = (settings.radius * settings.spacing).max(1e-6);
    let mut previous: Option<Vec3> = None;
    let mut dabs = 0u32;
    for event in &mut recipe.events {
        let sample = match event {
            RecipeEvent::Sample { sample, .. } | RecipeEvent::Stamp { sample, .. } => sample,
            RecipeEvent::Modulation { size, strength } => {
                if !(0.0..=4.0).contains(size) || !(0.0..=8.0).contains(strength) {
                    return Err("Brush settings exceed replay limits");
                }
                continue;
            }
        };
        let original_normal = sample.normal;
        *sample = project_sample(mesh, *sample, reach).ok_or(MISSED_SURFACE)?;
        if let Some(stamp) = &mut recipe.vdm {
            // Carry the original tangent-plane orientation, including the
            // stamp kernel's fallback when camera up parallels the normal.
            let normal = original_normal.normalize();
            let up = (stamp.up - normal * stamp.up.dot(normal))
                .try_normalize()
                .unwrap_or_else(|| normal.any_orthonormal_vector());
            let reorient = glam::Quat::from_rotation_arc(normal, sample.normal.normalize());
            stamp.up = reorient * up;
        }
        let position = sample.position;
        let count = match event {
            RecipeEvent::Sample { spacing, strength, max_dabs, .. } => {
                if !(1e-4..=128.0).contains(spacing) || !(0.0..=8.0).contains(strength) {
                    return Err("Brush settings exceed replay limits");
                }
                let count = previous.map_or(1, |last| {
                    ((last.distance(position) / (nominal * *spacing)).ceil() as u32).saturating_add(2).min(*max_dabs)
                });
                if count > MAX_SEGMENT_DABS {
                    return Err("Too many dabs between projected samples");
                }
                *max_dabs = count;
                count
            }
            RecipeEvent::Stamp { repeats, .. } => (*repeats).max(1),
            RecipeEvent::Modulation { .. } => unreachable!(),
        };
        let copies = recipe.symmetry.radial.max(1)
            * (1 << (u32::from(recipe.symmetry.x) + u32::from(recipe.symmetry.y) + u32::from(recipe.symmetry.z)));
        dabs = dabs.saturating_add(count.saturating_mul(copies));
        if dabs > MAX_DABS {
            return Err("Replay dab budget exceeded");
        }
        previous = Some(position);
    }
    previous.map(|_| dabs).ok_or("No brush samples to project")
}

fn project_sample(mesh: &Mesh, mut sample: StrokeSample, reach: f32) -> Option<StrokeSample> {
    let normal = sample.normal.normalize_or_zero();
    if normal == Vec3::ZERO {
        return None;
    }
    let hit = |sign: f32| {
        mesh.raycast(sample.position + normal * (sign * reach), normal * -sign)
            .filter(|hit| hit.t <= 2.0 * reach && hit.normal.dot(normal) > 0.5)
    };
    let target = match (hit(1.0_f32), hit(-1.0_f32)) {
        (Some(a), Some(b)) if a.point.distance(b.point) <= reach * 0.01 => a,
        (Some(a), Some(b)) => {
            let da = a.point.distance(sample.position);
            let db = b.point.distance(sample.position);
            if (da - db).abs() < reach * 0.1 {
                return None;
            }
            if da < db { a } else { b }
        }
        (Some(hit), None) | (None, Some(hit)) => hit,
        (None, None) => return None,
    };
    sample.position = target.point;
    sample.normal = target.normal;
    Some(sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_rejects_distant_and_back_facing_surfaces() {
        let mesh = oxy_mesh::primitives::plane(8, 2.0);
        let hit = mesh.raycast(Vec3::Y, -Vec3::Y).unwrap();
        let sample = StrokeSample { position: hit.point + hit.normal * 0.02, normal: hit.normal, pressure: 0.5 };
        let placed = project_sample(&mesh, sample, 0.05).unwrap();
        assert!(placed.position.distance(hit.point) < 1e-6);
        assert_eq!(placed.pressure, sample.pressure);
        assert!(project_sample(&mesh, sample, 0.01).is_none());
        assert!(project_sample(&mesh, StrokeSample { normal: -sample.normal, ..sample }, 0.05).is_none());
    }
}
