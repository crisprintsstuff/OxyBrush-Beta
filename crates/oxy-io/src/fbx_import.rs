//! Autodesk FBX import (`.fbx`), binary and ASCII.
//!
//! Supports modern FBX 7.x (versions 7.1 through 7.7) binary and ASCII via
//! `fbx-reader`, and legacy FBX 5.8 / 6.x via `fbx-rs`.
//!
//! Each mesh instance in the FBX scene is imported as an OxyBrush piece
//! with its node or mesh name, transformed into world space with its node
//! and geometry transforms (oriented to Y-up right-handed coordinates),
//! preserving UVs and materials as face groups, and welded into continuous
//! sculptable surfaces.

use crate::{Error, Result};
use glam::{Vec2, Vec3};
use oxy_mesh::{Mesh, rig::Rig};
use std::{collections::HashSet, path::Path};

mod rig;

fn err(msg: impl Into<String>) -> Error {
    Error::Format(msg.into())
}

/// Compute determinant of 3x3 upper-left submatrix of a 4x4 matrix.
fn det3x3(m: &fbx_reader::transform::Mat4) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Make a unique piece name if `name` is already in `seen`.
fn unique_name(name: &str, seen: &mut HashSet<String>) -> String {
    if !seen.contains(name) {
        seen.insert(name.to_string());
        return name.to_string();
    }
    let mut i = 2;
    loop {
        let candidate = format!("{name} {i}");
        if !seen.contains(&candidate) {
            seen.insert(candidate.clone());
            return candidate;
        }
        i += 1;
    }
}

pub struct FbxImport {
    pub pieces: Vec<FbxImportedPiece>,
    pub armature: Option<(String, Rig)>,
    pub warnings: Vec<String>,
}

pub struct FbxImportedPiece {
    pub name: String,
    pub mesh: Mesh,
    pub rig: Option<Rig>,
}

pub fn import_fbx_rigs(path: &Path) -> Result<FbxImport> {
    let stem = path.file_stem().map_or("Imported".into(), |s| s.to_string_lossy());
    import_parts(&std::fs::read(path)?, &stem, true)
}

/// Geometry-only entry point for callers that consume meshes.
pub fn import_pieces(bytes: &[u8], stem: &str) -> Result<Vec<(String, Mesh)>> {
    Ok(import_parts(bytes, stem, false)?.pieces.into_iter().map(|p| (p.name, p.mesh)).collect())
}

fn import_parts(bytes: &[u8], stem: &str, import_rigs: bool) -> Result<FbxImport> {
    // 1. Try modern FBX 7.x (binary and ASCII) via `fbx-reader`
    let limits = fbx_reader::Limits::default();
    if let Ok(scene) = fbx_reader::Scene::parse(bytes, &limits) {
        let instances = scene.mesh_instances();
        if !instances.is_empty() {
            let worlds = scene.hierarchy.evaluate_static();
            let axis_conv = scene.axes.as_ref().map(|a| a.conversion_to(&fbx_reader::scene::Axes::Y_UP));

            let mut warnings = Vec::new();
            let skins: Vec<_> = instances
                .iter()
                .map(|instance| {
                    if !import_rigs {
                        return None;
                    }
                    match scene.skin(instance.geometry_id, &limits) {
                        Ok(Some(skin)) if !skin.dual_quaternion && !skin.clusters.is_empty() => Some(skin),
                        Ok(Some(_)) => {
                            warnings.push(format!("{} has an unsupported FBX skin", instance.name));
                            None
                        }
                        Ok(None) => None,
                        Err(error) => {
                            warnings.push(format!("{} skin: {error}", instance.name));
                            None
                        }
                    }
                })
                .collect();
            // An editable character uses the FBX file's length unit. Apply
            // that conversion to every part of the character and its joints.
            let mut rig_space = axis_conv.unwrap_or(fbx_reader::transform::IDENTITY);
            for value in rig_space.iter_mut().take(3).flatten() {
                *value *= scene.unit_meters;
            }
            let binding = match rig::Binding::new(&scene, &skins, &rig_space) {
                Ok(binding) => binding,
                Err(error) => {
                    warnings.push(format!("FBX skeleton: {error}"));
                    None
                }
            };

            let axis_conv = if binding.is_some() { Some(rig_space) } else { axis_conv };
            let mut pieces = Vec::new();
            let mut seen_names = HashSet::new();

            for (inst, skin) in instances.into_iter().zip(skins) {
                let node_name = scene
                    .hierarchy
                    .nodes
                    .get(inst.node)
                    .map(|n| n.name.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(stem);

                let geom = scene.geometry(inst.geometry_id, &limits).map_err(|e| err(format!("FBX geometry: {e}")))?;

                let source_weights = binding.as_ref().zip(skin.as_ref()).and_then(|(binding, skin)| {
                    if skin.points() > oxy_mesh::rig::MAX_VERTICES {
                        warnings.push(format!(
                            "{node_name} exceeds the OxyPose limit of {} skin vertices",
                            oxy_mesh::rig::MAX_VERTICES
                        ));
                        return None;
                    }
                    match binding.weights(skin) {
                        Some(weights) => {
                            warnings.extend(skin.warnings.iter().cloned());
                            Some(weights)
                        }
                        None => {
                            warnings.push(format!("{node_name} has incompatible FBX bind frames or weights"));
                            None
                        }
                    }
                });
                let geom_world = if source_weights.is_some() {
                    binding
                        .as_ref()
                        .and_then(|b| b.geometry_bind(&scene, inst.node))
                        .or_else(|| worlds.get(inst.node).map(|w| w.geometry))
                } else {
                    worlds.get(inst.node).map(|w| w.geometry)
                };
                let final_mat = match (axis_conv, geom_world) {
                    (Some(ac), Some(gw)) => Some(fbx_reader::transform::mul(&ac, &gw)),
                    (Some(ac), None) => Some(ac),
                    (None, Some(gw)) => Some(gw),
                    (None, None) => None,
                };

                let flip_winding = final_mat.as_ref().is_some_and(|m| det3x3(m) < 0.0);

                let positions: Vec<Vec3> = geom
                    .positions
                    .iter()
                    .map(|&p| {
                        let pt =
                            if let Some(ref m) = final_mat { fbx_reader::transform::transform_point(m, p) } else { p };
                        Vec3::new(pt[0] as f32, pt[1] as f32, pt[2] as f32)
                    })
                    .collect();

                let mut tris = Vec::new();
                let mut uvs = Vec::new();
                let mut groups = Vec::new();
                // The polygon of each triangle, so quads stay quads.
                let mut faces = Vec::new();
                let has_materials = !geom.materials.is_empty();

                for (poly_idx, polygon) in geom.polygons.iter().enumerate() {
                    let mat_id = if has_materials { geom.materials.get(poly_idx).copied().unwrap_or(0) } else { 0 };

                    for corners in geom.triangulate(polygon) {
                        let a = geom.corners[corners[0] as usize];
                        let b = geom.corners[corners[1] as usize];
                        let c = geom.corners[corners[2] as usize];

                        if flip_winding {
                            tris.push([c, b, a]);
                        } else {
                            tris.push([a, b, c]);
                        }
                        faces.push(poly_idx as u32);

                        if has_materials {
                            groups.push(mat_id);
                        }

                        if let Some(ref uv_attr) = geom.uvs {
                            let uv_a = uv_attr
                                .at(corners[0] as usize)
                                .map_or(Vec2::ZERO, |u| Vec2::new(u[0] as f32, u[1] as f32));
                            let uv_b = uv_attr
                                .at(corners[1] as usize)
                                .map_or(Vec2::ZERO, |u| Vec2::new(u[0] as f32, u[1] as f32));
                            let uv_c = uv_attr
                                .at(corners[2] as usize)
                                .map_or(Vec2::ZERO, |u| Vec2::new(u[0] as f32, u[1] as f32));

                            if flip_winding {
                                uvs.push([uv_c, uv_b, uv_a]);
                            } else {
                                uvs.push([uv_a, uv_b, uv_c]);
                            }
                        }
                    }
                }

                if !tris.is_empty() {
                    let mesh = crate::finish_with_weld(
                        positions,
                        tris,
                        Vec::new(),
                        uvs,
                        groups,
                        faces,
                        source_weights.is_none(),
                    )?;
                    let rig = binding.as_ref().zip(source_weights).and_then(|(binding, weights)| {
                        let rig = binding.rig.with_source_weights(&weights, &mesh);
                        if rig.is_none() {
                            warnings.push(format!("{node_name} has a skin outside OxyPose's weight limits"));
                        }
                        rig
                    });
                    pieces.push(FbxImportedPiece { name: unique_name(node_name, &mut seen_names), mesh, rig });
                }
            }

            if !pieces.is_empty() {
                let armature = binding.filter(|_| pieces.iter().any(|p| p.rig.is_some())).map(|b| (b.name, b.rig));
                return Ok(FbxImport { pieces, armature, warnings });
            }
        }
    }

    // 2. Fallback: try legacy FBX (5.8 / 6.x) via `fbx-rs`
    let opts = fbx_rs::LoadOptions::default();
    let scene = fbx_rs::load(bytes, &opts).map_err(|e| err(format!("FBX parse error: {e:?}")))?;

    let mut pieces = Vec::new();
    let mut seen_names = HashSet::new();

    for node in scene.nodes() {
        if let Some(mesh_idx) = node.mesh() {
            let m = &scene.meshes()[mesh_idx];
            let raw_name = if !node.name().trim().is_empty() {
                node.name()
            } else if !m.name().trim().is_empty() {
                m.name()
            } else {
                stem
            };

            let geom_to_world = node.geometry_to_world();
            let flip_winding = m.reversed_winding();

            let positions: Vec<Vec3> = m
                .positions()
                .values()
                .iter()
                .map(|&p| {
                    let pt = geom_to_world.transform_point(p);
                    Vec3::new(pt[0] as f32, pt[1] as f32, pt[2] as f32)
                })
                .collect();

            let pos_indices = m.positions().indices();
            let triangles = m.triangles();
            let mut tris = Vec::with_capacity(triangles.len() / 3);
            let mut uvs = Vec::new();
            let first_uv_set = m.uv_sets().first();

            for &[t0, t1, t2] in triangles.as_chunks::<3>().0 {
                let c0 = t0 as usize;
                let c1 = t1 as usize;
                let c2 = t2 as usize;

                let a = pos_indices.get(c0).copied().unwrap_or(0);
                let b = pos_indices.get(c1).copied().unwrap_or(0);
                let c = pos_indices.get(c2).copied().unwrap_or(0);

                if flip_winding {
                    tris.push([c, b, a]);
                } else {
                    tris.push([a, b, c]);
                }

                if let Some(uv_set) = first_uv_set {
                    let uv_indices = uv_set.uv().indices();
                    let uv_vals = uv_set.uv().values();

                    let uv_at = |ci: usize| -> Vec2 {
                        uv_indices
                            .get(ci)
                            .and_then(|&vi| uv_vals.get(vi as usize))
                            .map_or(Vec2::ZERO, |u| Vec2::new(u[0] as f32, u[1] as f32))
                    };

                    let ua = uv_at(c0);
                    let ub = uv_at(c1);
                    let uc = uv_at(c2);

                    if flip_winding {
                        uvs.push([uc, ub, ua]);
                    } else {
                        uvs.push([ua, ub, uc]);
                    }
                }
            }

            if !tris.is_empty() {
                let mesh = crate::finish_with(positions, tris, Vec::new(), uvs, Vec::new(), Vec::new())?;
                let piece_name = unique_name(raw_name, &mut seen_names);
                pieces.push(FbxImportedPiece { name: piece_name, mesh, rig: None });
            }
        }
    }

    if pieces.is_empty() {
        return Err(err("no triangles found in FBX file"));
    }

    Ok(FbxImport { pieces, armature: None, warnings: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parse_corpus_fbx_files_if_present() {
        let dir = Path::new("/home/cris/oxylabs/FbxFiles");
        if !dir.exists() {
            return;
        }

        // 1. Dragon 2.5_fbx.fbx (FBX 7.4 binary)
        let file_2_5 = dir.join("Dragon 2.5_fbx.fbx");
        if file_2_5.exists() {
            let bytes = std::fs::read(&file_2_5).expect("read Dragon 2.5_fbx.fbx");
            let pieces = import_pieces(&bytes, "Dragon").expect("import Dragon 2.5_fbx.fbx");
            assert_eq!(pieces.len(), 1);
            let (ref name, ref mesh) = pieces[0];
            assert_eq!(name, "Cube");
            assert_eq!(mesh.triangle_count(), 37986);
            assert_eq!(mesh.vertex_count(), 19381);
            assert!(mesh.has_uvs());
            assert_eq!(mesh.groups().iter().copied().max(), Some(2));
        }

        // 2. Dragon_Baked_Actions_fbx_7.4_binary.fbx (FBX 7.4 binary)
        let file_7_4 = dir.join("Dragon_Baked_Actions_fbx_7.4_binary.fbx");
        if file_7_4.exists() {
            let bytes = std::fs::read(&file_7_4).expect("read Dragon 7.4 binary");
            let pieces = import_pieces(&bytes, "Dragon").expect("import Dragon 7.4 binary");
            assert_eq!(pieces.len(), 1);
            let (ref name, ref mesh) = pieces[0];
            assert_eq!(name, "Dragon_Mesh");
            assert_eq!(mesh.triangle_count(), 37986);
            assert_eq!(mesh.vertex_count(), 19381);
            assert!(mesh.has_uvs());
        }

        // 3. Dragon_Baked_Actions_fbx_6.1_ASCII.fbx (FBX 6.1 ASCII)
        let file_6_1 = dir.join("Dragon_Baked_Actions_fbx_6.1_ASCII.fbx");
        if file_6_1.exists() {
            let bytes = std::fs::read(&file_6_1).expect("read Dragon 6.1 ASCII");
            let pieces = import_pieces(&bytes, "Dragon").expect("import Dragon 6.1 ASCII");
            assert_eq!(pieces.len(), 1);
            let (ref name, ref mesh) = pieces[0];
            assert_eq!(name, "Dragon_Mesh");
            assert_eq!(mesh.triangle_count(), 37986);
            assert_eq!(mesh.vertex_count(), 19381);
        }
    }
}
