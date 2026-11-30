//! Prepare the pinned starter data and its manifest using upstream OxyCharacter.

#[path = "../body_skin.rs"]
mod body_skin;
#[path = "../catalog.rs"]
mod catalog;
#[path = "../wardrobe.rs"]
mod wardrobe;

use character_fit::author_builtins;
use character_io::{bundle, makehuman};
use character_rig::pose;
use glam::Vec3;
use serde_json::{json, Value};
use std::{env, error::Error, fs, path::PathBuf};
use wardrobe::Garment;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let source = PathBuf::from(args.next().ok_or("expected the pinned MakeHuman data directory")?);
    let output = PathBuf::from(args.next().ok_or("expected an output directory")?);
    let mut asset = makehuman::import(&source)?;
    let project = character_project::Project::new(character_project::BaseRef::of(&asset));
    fs::write(output.join("Starter.oxyc"), project.to_json())?;
    let rig = asset.rig.as_ref().ok_or("starter data has no default rig")?;
    body_skin::prepare(
        &source,
        &asset.mesh.base.positions,
        rig,
        std::io::BufWriter::new(fs::File::create(output.join("body-skin.bin"))?),
    )?;
    // Preserve indices from the standalone importer. Translation does not
    // affect deltas or weights. Ground both body and joint helper points.
    let (lowest, _) = makehuman::bounds(&asset.mesh.base.positions);
    for point in asset.mesh.base.positions.iter_mut().chain(&mut asset.mesh.aux) {
        *point -= Vec3::Y * lowest.y;
    }
    asset.render = None;
    let bones: Vec<_> = rig.bones.iter().map(|bone| bone.name.clone()).collect();
    let garments: Vec<Garment> =
        author_builtins(&asset.mesh.base.positions, &asset.mesh.base.indices, Some(&rig.skin), Some(&bones))
            .into_iter()
            .map(|garment| Garment {
                id: garment.id.into(),
                positions: garment.mesh.positions,
                triangles: garment.mesh.triangles,
                binding: garment.binding,
                skin: garment.skin,
                settings: garment.settings,
            })
            .collect();

    let mut params = vec![
        json!({"id":"height","label":"Height","min":1.3,"max":2.3,"default":1.75,"step":0.01,
               "help":"Standing height in scene units before posing."}),
        json!({"id":"offset","label":"Horizontal offset","min":-5,"max":5,"default":2.0,"step":0.1,
               "help":"X position when the project already has pieces."}),
    ];
    params.push(heading("morphs", "Body morphs"));
    assert_eq!(params.len(), catalog::MORPH_START);
    for (id, label) in catalog::MORPHS {
        let source = asset.catalog.param(id).ok_or_else(|| format!("missing OxyCharacter slider {id}"))?;
        params.push(
            json!({"id":id,"label":label,"min":source.min,"max":source.max,"default":source.default,"step":0.01}),
        );
    }
    params.push(heading("rig", "Pose"));
    assert_eq!(params.len(), catalog::POSE);
    params.push(choice("pose", "Rig pose", pose::PRESETS.iter().map(|p| p.name)));
    assert_eq!(params.len(), catalog::BONE);
    params.push(choice("bone", "Rotate bone", std::iter::once("None").chain(bones.iter().map(String::as_str))));
    assert_eq!(params.len(), catalog::ROTATION);
    for (axis, id) in [("X", "rotate_x"), ("Y", "rotate_y"), ("Z", "rotate_z")] {
        params.push(json!({"id":id,"label":format!("Bone {axis} (°)"),"min":-180,"max":180,"default":0,"step":1,
                           "draft_only":true,
                           "help":"Local rotation layered over the chosen pose for the selected bone."}));
    }
    params.push(heading("wardrobe", "Wardrobe"));
    assert_eq!(params.len(), catalog::CLOTHING);
    for (id, label) in catalog::OUTFIT {
        if !garments.iter().any(|garment| garment.id == id) {
            return Err(format!("upstream generator could not author {label}").into());
        }
        params.push(json!({"type":"toggle","id":id,"label":label,"default":false}));
    }
    assert_eq!(params.len(), catalog::TIGHTNESS);
    params.push(json!({"id":"tightness","label":"Outfit tightness","min":0,"max":1,"default":0.5,"step":0.01}));
    assert_eq!(params.len(), catalog::PARAM_COUNT);

    let manifest = json!({
        "id":"oxycharacter",
        "name":"OxyCharacter",
        "version":env!("CARGO_PKG_VERSION"),
        "api":7,
        "workspace":"Character",
        "workspace_panels":["rig_pose"],
        "workspace_pages":[
            {"label":"Body","start":"height"},
            {"label":"Pose","start":"rig"},
            {"label":"Wardrobe","start":"wardrobe"},
        ],
        "description":"Shape, pose, and dress a character.",
        "capabilities":["add_pieces", "add_rigs", "follow_rig"],
        "commands":[{"id":"create","label":"Create character","preview":"new_pieces","preview_label":"Start character"}],
        "params":params,
    });
    bundle::write(&asset, fs::File::create(output.join("body.oxyb"))?)?;
    serde_json::to_writer(fs::File::create(output.join("wardrobe.json"))?, &garments)?;
    fs::write(output.join("plugin.json"), serde_json::to_vec_pretty(&manifest)?)?;
    Ok(())
}

fn choice<'a>(id: &str, label: &str, options: impl IntoIterator<Item = &'a str>) -> Value {
    json!({"type":"choice","id":id,"label":label,"options":options.into_iter().collect::<Vec<_>>(),"default":0,"draft_only":true})
}

fn heading(id: &str, text: &str) -> Value {
    json!({"type":"label","id":id,"text":text})
}
