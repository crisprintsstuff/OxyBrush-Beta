use super::{voxelize, Output};
use glam::Vec3;
use wasm_bindgen::prelude::*;

const RESOLUTIONS: [u32; 3] = [32, 64, 128];
const MAX_INPUT_VERTICES: usize = 160_000;
const MAX_INPUT_TRIANGLES: usize = 160_000;

#[wasm_bindgen(raw_module = "oxybrush")]
extern "C" {
    fn active_piece() -> i32;
    fn vertex_count(piece: i32) -> i32;
    fn triangle_count(piece: i32) -> i32;
    fn read_positions(piece: i32, ptr: i32, max: i32) -> i32;
    fn read_triangles(piece: i32, ptr: i32, max: i32) -> i32;
    fn read_hidden(piece: i32, ptr: i32, max: i32) -> i32;
    fn param(index: i32) -> f32;
    fn log(ptr: i32, len: i32);
    fn progress(fraction: f32) -> i32;
    fn add_piece(name_ptr: i32, name_len: i32, pos_ptr: i32, vcount: i32, tri_ptr: i32, tcount: i32) -> i32;
}

#[wasm_bindgen]
pub fn run(command: i32) {
    if command != 0 || progress(0.0) != 0 {
        return;
    }
    match build() {
        Ok(Some(output)) if progress(1.0) == 0 => {
            let name = "Voxelized piece";
            let coordinates: Vec<[f32; 3]> = output.positions.iter().map(|p| p.to_array()).collect();
            let result = add_piece(
                name.as_ptr() as i32,
                name.len() as i32,
                coordinates.as_ptr() as i32,
                coordinates.len() as i32,
                output.triangles.as_ptr() as i32,
                output.triangles.len() as i32,
            );
            if result < 0 {
                report("OxyBrush could not add the voxel mesh");
            } else {
                report(&format!("{} voxel triangles", output.triangles.len()));
            }
        }
        Err(message) => report(message),
        Ok(_) => {}
    }
}

fn build() -> Result<Option<Output>, &'static str> {
    let active = active_piece();
    if active < 0 {
        return Err("Select a mesh piece to voxelize");
    }
    let vertices = vertex_count(active);
    let faces = triangle_count(active);
    if vertices < 3 || faces < 1 {
        return Err("Select a mesh piece with visible faces");
    }
    if vertices as usize > MAX_INPUT_VERTICES || faces as usize > MAX_INPUT_TRIANGLES {
        return Err("The selected mesh exceeds the add-on's input limit. Select a lower level or simplify a copy.");
    }

    let mut coordinates = vec![[0.0f32; 3]; vertices as usize];
    let mut triangles = vec![[0u32; 3]; faces as usize];
    let mut hidden = vec![0u8; faces as usize];
    if read_positions(active, coordinates.as_mut_ptr() as i32, vertices) != vertices
        || read_triangles(active, triangles.as_mut_ptr() as i32, faces) != faces
        || read_hidden(active, hidden.as_mut_ptr() as i32, faces) != faces
    {
        return Err("OxyBrush could not read the selected mesh");
    }
    let points: Vec<_> = coordinates.into_iter().map(Vec3::from_array).collect();
    let mut visibility = hidden.into_iter();
    triangles.retain(|_| visibility.next() == Some(0));
    let resolution = RESOLUTIONS[(param(0) as usize).min(RESOLUTIONS.len() - 1)];
    voxelize(&points, &triangles, resolution, param(1) != 0.0, |value| progress(value) == 0)
}

fn report(message: &str) {
    log(message.as_ptr() as i32, message.len() as i32);
}
