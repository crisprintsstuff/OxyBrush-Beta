//! OxyCharacter's procedural engines inside OxyBrush's numeric mesh plug-in ABI.

#![cfg(target_arch = "wasm32")]

mod body_skin;
mod catalog;
mod wardrobe;

use character_fit::{fit, Bvh};
use character_io::{bundle, makehuman, CharacterAsset};
use character_morph::resolve;
use character_rig::{pose, skin_with, Influence, Rig};
use glam::{EulerRot, Mat4, Quat, Vec3};
use std::{cell::OnceCell, convert::TryInto};
use wardrobe::Garment;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(raw_module = "oxybrush")]
extern "C" {
    fn param(index: i32) -> f32;
    fn piece_count() -> i32;
    fn log(ptr: i32, len: i32);
    fn progress(fraction: f32) -> i32;
    fn add_piece_rig(piece: i32, ptr: i32, len: i32) -> i32;
    fn add_rig_follower(piece: i32, body: i32, ptr: i32, len: i32) -> i32;
    fn add_piece(name_ptr: i32, name_len: i32, pos_ptr: i32, vcount: i32, tri_ptr: i32, tcount: i32) -> i32;
}

type Data = (CharacterAsset, Vec<Garment>);

thread_local! {
    static DATA: OnceCell<Data> = const { OnceCell::new() };
}

fn load() -> Data {
    let asset = bundle::read(&include_bytes!(concat!(env!("OXY_CHARACTER_ASSET_DIR"), "/body.oxyb"))[..])
        .expect("prepared OxyCharacter bundle");
    let wardrobe = serde_json::from_slice(include_bytes!(concat!(env!("OXY_CHARACTER_ASSET_DIR"), "/wardrobe.json")))
        .expect("prepared OxyCharacter wardrobe");
    (asset, wardrobe)
}

#[wasm_bindgen]
pub fn run(command: i32) {
    if command != 0 || progress(0.05) != 0 {
        return;
    }
    let inputs: [f32; catalog::PARAM_COUNT] = std::array::from_fn(|i| param(i as i32));
    DATA.with(|data| generate(data.get_or_init(load), &inputs));
}

fn generate((asset, wardrobe): &Data, inputs: &[f32; catalog::PARAM_COUNT]) {
    let mut params = asset.catalog.defaults();
    for (index, (id, _)) in catalog::MORPHS.iter().enumerate() {
        params.insert((*id).into(), inputs[catalog::MORPH_START + index]);
    }
    let (weights, _) = resolve(&asset.mesh, &asset.catalog.evaluate(&params));
    let body = asset.mesh.evaluate(&weights);
    let aux = asset.mesh.evaluate_aux(&weights);
    let rig = asset.rig.as_ref().expect("prepared default rig");
    let bind = rig.bind_matrices(&rig.joint_positions(&body, &aux));
    let preset = &pose::PRESETS[inputs[catalog::POSE] as usize];
    let mut rotations = pose::solve(rig, &bind, preset);
    let edited_bone = (inputs[catalog::BONE] as usize).checked_sub(1);
    if let Some(bone) = edited_bone {
        let [x, y, z]: [f32; 3] = inputs[catalog::ROTATION..catalog::ROTATION + 3].try_into().unwrap();
        rotations[bone] *= Quat::from_euler(EulerRot::XYZ, x.to_radians(), y.to_radians(), z.to_radians());
    }
    share_arm_elevation(rig, &bind, &mut rotations, edited_bone);
    let posed = rig.pose_matrices(&bind, &rotations);
    let skin: Vec<Mat4> = posed.iter().zip(&bind).map(|(p, b)| *p * b.inverse()).collect();

    let (low, high) = makehuman::bounds(&body);
    let scale = inputs[0] / (high.y - low.y).max(1e-4);
    let x = if piece_count() > 0 { inputs[1] } else { 0.0 };
    let offset = Vec3::new(x, -(low.y + high.y) * 0.5 * scale, 0.0);
    let indices = &asset.mesh.base.indices;
    let posed_body = body_skin::skin(&body, &skin);
    if progress(0.25) != 0 {
        return;
    }

    let selected = catalog::OUTFIT.iter().enumerate().filter(|(index, _)| inputs[catalog::CLOTHING + index] != 0.0);
    // The fitted garments all use the same morphed body for clearance.
    let surface = OnceCell::new();
    let normals = OnceCell::new();
    let mut followers = Vec::new();
    for (index, (id, name)) in selected {
        let garment = wardrobe.iter().find(|item| &item.id == id).expect("prepared garment");
        let mesh = garment.mesh();
        let mut settings = garment.settings.clone();
        settings.tightness = inputs[catalog::TIGHTNESS];
        let margin = std::mem::replace(&mut settings.margin, 0.0);
        let normals = normals.get_or_init(|| asset.mesh.base.compute_normals(&body));
        let mut fitted = fit(&body, indices, normals, &mesh, &garment.binding, &settings);
        if margin > 0.0 {
            let surface = surface.get_or_init(|| Bvh::build(&body, indices));
            maintain_clearance(&mut fitted, surface, indices, normals, margin);
        }
        let (positions, _) = skin_with(&garment.skin, &fitted, &vec![Vec3::Y; fitted.len()], &skin);
        if progress(0.4 + 0.1 * index as f32) != 0 {
            return;
        }
        let piece = emit(name, positions, &mesh.flat_indices(), scale, offset);
        followers.push((piece, &garment.skin));
    }

    // Add the body last so the project selects it for sculpting.
    let piece = emit("OxyCharacter Body", posed_body, indices, scale, offset);
    let placement = Mat4::from_scale_rotation_translation(Vec3::splat(scale), Quat::IDENTITY, offset);
    let payload = rig_payload(rig, &bind, &rotations, placement);
    assert_eq!(
        add_piece_rig(piece, payload.as_ptr() as i32, payload.len() as i32),
        0,
        "OxyBrush rejected the body rig"
    );
    for (child, skin) in followers {
        let weights = encode_weights(skin);
        assert_eq!(
            add_rig_follower(child, piece, weights.as_ptr() as i32, weights.len() as i32),
            0,
            "OxyBrush rejected a fitted piece's rig"
        );
    }
    let message = "Created a sculptable character from OxyCharacter";
    log(message.as_ptr() as i32, message.len() as i32);
}

fn share_arm_elevation(rig: &Rig, bind: &[Mat4], rotations: &mut [Quat], edited_bone: Option<usize>) {
    let posed = rig.pose_matrices(bind, rotations);
    for (clavicle, upper_arm, side) in [("clavicle.L", "upperarm01.L", 1.0), ("clavicle.R", "upperarm01.R", -1.0)] {
        let (Some(clavicle), Some(upper_arm)) = (rig.bone_index(clavicle), rig.bone_index(upper_arm)) else { continue };
        if edited_bone == Some(clavicle) {
            continue;
        }
        // Measure elevation relative to the clavicle so torso and clavicle edits
        // don't masquerade as arm elevation. The two bind directions share the same frame.
        let rest_dir = bind[upper_arm].y_axis.truncate();
        let posed_dir = (bind[clavicle] * posed[clavicle].inverse() * posed[upper_arm]).y_axis.truncate();
        let raised_by = posed_dir.y.clamp(-1.0, 1.0).asin() - rest_dir.y.clamp(-1.0, 1.0).asin();
        if raised_by <= 1e-4 {
            continue;
        }
        // Let the shoulder girdle contribute to arm elevation. Counter-rotate the
        // humerus so the preset and manual bone controls retain their aim and twist.
        let axis = (posed[clavicle] * bind[clavicle].inverse()).transform_vector3(Vec3::Z).normalize();
        let lift = Quat::from_axis_angle(axis, side * raised_by * 0.18);
        rig.turn_world(bind, rotations, clavicle, lift);
        rig.turn_world(bind, rotations, upper_arm, lift.conjugate());
    }
}

fn maintain_clearance(points: &mut [Vec3], surface: &Bvh, indices: &[u32], normals: &[Vec3], margin: f32) {
    for point in points {
        let Some(hit) = surface.closest(*point) else { continue };
        let start = hit.triangle as usize * 3;
        let normal = indices[start..start + 3]
            .iter()
            .zip(hit.bary)
            .map(|(&vertex, weight)| normals[vertex as usize] * weight)
            .sum::<Vec3>()
            .try_normalize()
            .unwrap_or(Vec3::Y);
        if (*point - hit.point).dot(normal) < margin {
            *point = hit.point + normal * margin;
        }
    }
}

fn emit(name: &str, points: Vec<Vec3>, indices: &[u32], scale: f32, offset: Vec3) -> i32 {
    let positions: Vec<[f32; 3]> = points.into_iter().map(|p| (p * scale + offset).to_array()).collect();
    let added = add_piece(
        name.as_ptr() as i32,
        name.len() as i32,
        positions.as_ptr() as i32,
        positions.len() as i32,
        indices.as_ptr() as i32,
        (indices.len() / 3) as i32,
    );
    // A guest trap causes the host to discard all pending pieces.
    assert!(added >= 0, "OxyBrush rejected a generated mesh");
    added
}

fn rig_payload(rig: &Rig, bind: &[Mat4], rotations: &[Quat], placement: Mat4) -> Vec<u8> {
    // Version 1 of OxyBrush's numeric add_piece_rig ABI. Emit the same
    // normalized weights and bone convention used to draw the draft.
    let mut out = vec![1];
    out.extend(placement.to_cols_array().into_iter().flat_map(f32::to_le_bytes));
    out.extend(u16::try_from(rig.bones.len()).unwrap().to_le_bytes());
    for ((bone, frame), rotation) in rig.bones.iter().zip(bind).zip(rotations) {
        out.push(u8::try_from(bone.name.len()).unwrap());
        out.extend(bone.name.as_bytes());
        out.extend(bone.parent.map_or(u16::MAX, |index| u16::try_from(index).unwrap()).to_le_bytes());
        out.extend(frame.to_cols_array().into_iter().flat_map(f32::to_le_bytes));
        out.extend(rotation.normalize().to_array().into_iter().flat_map(f32::to_le_bytes));
        out.extend([0; 12]); // No editor-applied local offsets yet.
    }
    out.extend(body_skin::weights());
    out
}

fn encode_weights(skin: &[Influence]) -> Vec<u8> {
    let mut out = Vec::with_capacity(skin.len() * 25);
    for entry in skin {
        let weights = entry.weights.iter().copied().filter(|&weight| weight > 0.0);
        let total = weights.clone().sum::<f32>();
        out.push(weights.count() as u8);
        for (bone, weight) in entry.bones.into_iter().zip(entry.weights) {
            if weight > 0.0 {
                out.extend(bone.to_le_bytes());
                out.extend((weight / total).to_le_bytes());
            }
        }
    }
    out
}
