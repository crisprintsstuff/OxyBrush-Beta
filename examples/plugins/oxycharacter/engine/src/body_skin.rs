//! The add-on can keep every weight from the starter rig. Truncating to the
//! four strongest influences makes neighboring shoulder vertices disagree
//! about whether they follow the arm.

const ENTRY_SIZE: usize = 6;

#[cfg(not(target_arch = "wasm32"))]
pub fn prepare(
    source: &std::path::Path,
    body: &[glam::Vec3],
    rig: &character_rig::Rig,
    mut output: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::{collections::BTreeMap, fs};

    #[derive(serde::Deserialize)]
    struct SourceWeights {
        weights: BTreeMap<String, Vec<(usize, f32)>>,
    }

    let obj = character_io::obj::parse(&fs::read_to_string(source.join("3dobjs/base.obj"))?, "base.obj")?;
    let group = obj.group_index("body").ok_or("missing starter body group")?;
    let mut used = vec![false; obj.positions.len()];
    for (face, face_group) in &obj.faces {
        if *face_group == group {
            for &index in face {
                used[index as usize] = true;
            }
        }
    }
    // Use the importer's original-index order and check that the resulting
    // mapping still matches the imported mesh before attaching weights to it.
    let body_indices = used.iter().enumerate().filter_map(|(index, &keep)| keep.then_some(index));
    if !body_indices
        .clone()
        .map(|index| obj.positions[index] * character_io::makehuman::UNIT_SCALE)
        .eq(body.iter().copied())
    {
        return Err("starter skin indices do not match the imported body".into());
    }
    let mut remap = vec![None; obj.positions.len()];
    for (index, original) in body_indices.enumerate() {
        remap[original] = Some(index);
    }
    let weights: SourceWeights = serde_json::from_reader(fs::File::open(source.join("rigs/default_weights.mhw"))?)?;
    let mut per_vertex = vec![Vec::new(); body.len()];
    for (name, entries) in weights.weights {
        let Some(bone) = rig.bone_index(&name) else { continue };
        let bone = u16::try_from(bone)?;
        for (original, weight) in entries {
            let Some(vertex) = *remap.get(original).ok_or("starter weight references an invalid vertex")? else {
                continue;
            };
            if weight.is_finite() && weight > 0.0 {
                per_vertex[vertex].push((bone, weight));
            }
        }
    }
    let mut neighbors = vec![Vec::new(); body.len()];
    for (face, face_group) in &obj.faces {
        if *face_group != group {
            continue;
        }
        for (&a, &b) in face.iter().zip(face.iter().cycle().skip(1)) {
            let a = remap[a as usize].expect("remapped body corner");
            let b = remap[b as usize].expect("remapped body corner");
            neighbors[a].push(b);
            neighbors[b].push(a);
        }
    }
    for ring in &mut neighbors {
        ring.sort_unstable();
        ring.dedup();
    }
    for influences in &mut per_vertex {
        let sum: f32 = influences.iter().map(|&(_, weight)| weight).sum();
        for (_, weight) in influences {
            *weight /= sum;
        }
    }
    soften_shoulders(rig, &neighbors, &mut per_vertex);
    // Per vertex: one count byte followed by little-endian bone/weight pairs.
    for influences in per_vertex {
        let weight_sum: f32 = influences.iter().map(|&(_, weight)| weight).sum();
        output.write_all(&[u8::try_from(influences.len())?])?;
        for (bone, weight) in influences {
            let mut entry = [0; ENTRY_SIZE];
            entry[..2].copy_from_slice(&bone.to_le_bytes());
            entry[2..].copy_from_slice(&(weight / weight_sum).to_le_bytes());
            output.write_all(&entry)?;
        }
    }
    output.flush()?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn soften_shoulders(rig: &character_rig::Rig, neighbors: &[Vec<usize>], weights: &mut [Vec<(u16, f32)>]) {
    let joints: Vec<_> = ["clavicle.L", "shoulder01.L", "clavicle.R", "shoulder01.R"]
        .into_iter()
        .filter_map(|name| rig.bone_index(name))
        .collect();
    let shoulder: Vec<f32> = weights
        .iter()
        .map(|influences| influences.iter().filter(|(bone, _)| joints.contains(&usize::from(*bone))).map(|p| p.1).sum())
        .collect();
    let mix: Vec<f32> = neighbors
        .iter()
        .enumerate()
        .map(|(vertex, ring)| {
            let mean = ring.iter().map(|&neighbor| shoulder[neighbor]).sum::<f32>() / ring.len().max(1) as f32;
            // Taper over the shoulder girdle and one connecting ring of skin.
            0.6 * (4.0 * shoulder[vertex].max(mean)).min(1.0)
        })
        .collect();
    let mut next = weights.to_vec();
    let mut blended = vec![0.0; rig.bones.len()];
    for _ in 0..4 {
        for (vertex, ring) in neighbors.iter().enumerate() {
            let mix = mix[vertex];
            if ring.is_empty() || mix == 0.0 {
                continue;
            }
            blended.fill(0.0);
            for &(bone, weight) in &weights[vertex] {
                blended[usize::from(bone)] += weight * (1.0 - mix);
            }
            let share = mix / ring.len() as f32;
            for &neighbor in ring {
                for &(bone, weight) in &weights[neighbor] {
                    blended[usize::from(bone)] += weight * share;
                }
            }
            // Preserve meaningful influences without growing a long tail of
            // tiny weights when repeatedly averaging neighboring vertices.
            next[vertex].clear();
            next[vertex].extend(blended.iter().enumerate().filter(|&(_, &w)| w > 1e-5).map(|(i, &w)| (i as u16, w)));
        }
        weights.swap_with_slice(&mut next);
    }
}

#[cfg(target_arch = "wasm32")]
pub fn weights() -> &'static [u8] {
    include_bytes!(concat!(env!("OXY_CHARACTER_ASSET_DIR"), "/body-skin.bin"))
}

#[cfg(target_arch = "wasm32")]
pub fn skin(body: &[glam::Vec3], transforms: &[glam::Mat4]) -> Vec<glam::Vec3> {
    let mut data = weights();
    body.iter()
        .map(|&point| {
            let (&count, rest) = data.split_first().expect("prepared skin weight count");
            let (entries, rest) = rest.split_at(usize::from(count) * ENTRY_SIZE);
            data = rest;
            if entries.is_empty() {
                return point;
            }
            entries
                .chunks_exact(ENTRY_SIZE)
                .map(|entry| {
                    let bone = usize::from(u16::from_le_bytes([entry[0], entry[1]]));
                    let weight = f32::from_le_bytes([entry[2], entry[3], entry[4], entry[5]]);
                    transforms[bone].transform_point3(point) * weight
                })
                .sum()
        })
        .collect()
}
