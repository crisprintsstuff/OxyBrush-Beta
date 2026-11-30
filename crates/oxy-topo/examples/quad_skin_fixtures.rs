//! Write the RFC 0038 preview fixtures as polygon OBJ files.

use glam::Vec3;
use oxy_mesh::{armature::Armature, catmull_clark::subdivide_levels, retopo::Cage};
use oxy_topo::quad_skin_armature;
use std::io::{BufWriter, Write};
use std::path::Path;

fn write_obj(path: &Path, cage: &Cage) -> std::io::Result<()> {
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    for p in &cage.positions {
        writeln!(file, "v {} {} {}", p.x, p.y, p.z)?;
    }
    for face in &cage.faces {
        write!(file, "f")?;
        for &index in &face.corners {
            write!(file, " {}", index + 1)?;
        }
        writeln!(file)?;
    }
    file.flush()
}

fn fork(width: f32, height: f32) -> Armature {
    let mut armature = Armature::new(Vec3::new(0.0, -3.0, 0.0), 0.34, Some(0.0));
    let joint = armature.add_child(0, Vec3::ZERO, 0.24);
    armature.add_child(joint, Vec3::new(width, height, 0.0), 0.11);
    armature
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args_os().nth(1).ok_or("usage: quad_skin_fixtures OUTPUT_DIRECTORY")?;
    let out = Path::new(&out);
    std::fs::create_dir_all(out)?;
    let mut bent = Armature::new(Vec3::ZERO, 0.4, None);
    let middle = bent.add_child(0, Vec3::Y * 2.0, 0.3);
    bent.add_child(middle, Vec3::new(1.2, 4.0, 0.0), 0.15);

    let mut side_branch = Armature::new(Vec3::NEG_X * 3.0, 0.44, None);
    let junction = side_branch.add_child(0, Vec3::ZERO, 0.44);
    side_branch.add_child(junction, Vec3::X * 3.0, 0.39);
    side_branch.add_child(junction, Vec3::new(1.4, 2.6, 0.0), 0.32);

    let mut two_forks = Armature::new(Vec3::ZERO, 0.4, Some(0.0));
    two_forks.add_child(0, Vec3::new(2.0, -0.8, 0.0), 0.18);
    let bend = two_forks.add_child(0, Vec3::new(0.0, 1.5, 0.35), 0.36);
    let upper = two_forks.add_child(bend, Vec3::Y * 3.0, 0.4);
    two_forks.add_child(upper, Vec3::new(2.0, 3.8, 0.0), 0.18);

    let mut hand = Armature::new(Vec3::NEG_Y * 1.8, 0.27, None);
    let wrist = hand.add_child(0, Vec3::ZERO, 0.31);
    for (x, y, z, radius) in [
        (-0.77, 0.62, 0.12, 0.11),
        (-0.39, 0.98, 0.0, 0.094),
        (-0.10, 1.12, -0.025, 0.088),
        (0.21, 1.02, 0.01, 0.086),
        (0.49, 0.86, 0.055, 0.076),
    ] {
        let digit = hand.add_child(wrist, Vec3::new(x, y, z), radius);
        hand.add_child(digit, Vec3::new(x * 1.25, y + 0.48, z + 0.13), radius * 0.74);
    }

    for (name, armature) in [
        ("bent", bent),
        ("acute", fork(0.8, 3.0)),
        ("wide", fork(2.5, 1.0)),
        ("side-branch", side_branch),
        ("two-forks", two_forks),
        ("hand", hand),
    ] {
        let cage = quad_skin_armature(&armature, Default::default())?;
        let smooth = subdivide_levels(&cage, 2);
        let mut valences = vec![0; smooth.positions.len()];
        for face in &smooth.faces {
            for &vertex in &face.corners {
                valences[vertex as usize] += 1;
            }
        }
        let peak = valences.iter().max().copied().unwrap_or_default();
        let poles = valences.iter().filter(|&&valence| valence > 4).count();
        println!(
            "{name}: {} cage quads, {} cage triangles, {} level-two quads, {poles} poles above four faces, peak {peak}",
            cage.quad_count(),
            cage.triangle_count(),
            smooth.faces.len(),
        );
        write_obj(&out.join(format!("{name}-cage.obj")), &cage)?;
        write_obj(&out.join(format!("{name}-smooth.obj")), &smooth)?;
    }
    Ok(())
}
