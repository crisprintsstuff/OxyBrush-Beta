use super::{Editor, JobResult};
use oxy_mesh::Mesh;
use std::path::Path;

impl Editor {
    pub(super) fn export_fbx(&mut self, path: &Path) {
        if self.protected_path(path) {
            self.status = "Choose a new FBX filename to keep the source file".into();
            return;
        }
        // Finish the current edit before the worker takes a scene snapshot.
        self.pointer_up();
        self.living_sync();
        let pieces: Vec<_> = self.scene.pieces.iter().filter(|p| p.visible && !p.is_armature()).collect();
        let armature_name = pieces
            .iter()
            .find(|p| p.rig.is_some())
            .and_then(|p| p.parent)
            .and_then(|parent| self.scene.get(parent))
            .filter(|p| p.is_armature())
            .map_or_else(|| "Armature".to_owned(), |p| p.name.clone());
        let pieces: Vec<_> =
            pieces.into_iter().map(|p| (p.name.clone(), p.mesh.clone(), p.rig.clone(), p.multires.clone())).collect();
        let path = path.to_owned();
        self.start_job("Exporting FBX bind pose".into(), Vec::new(), move || {
            let mut prepared = Vec::with_capacity(pieces.len());
            let mut used_base = false;
            for (name, mesh, rig, stack) in pieces {
                if let Some((rig, mut stack)) = rig.as_ref().zip(stack) {
                    let error = || format!("{name} needs a valid base subdivision skin before FBX export");
                    if !rig.fits_surface(&mesh, Some(&stack)) {
                        return Err(error());
                    }
                    let base = Mesh::from_data(stack.set_level(&mesh, 0));
                    stack.bind(&base);
                    let rig = rig.exchange_base(&stack, &base).ok_or_else(error)?;
                    used_base = true;
                    prepared.push((name, base, Some(rig)));
                } else {
                    prepared.push((name, mesh, rig));
                }
            }
            let parts: Vec<_> = prepared
                .iter()
                .map(|(name, mesh, rig)| oxy_io::FbxExportPiece { name, mesh, rig: rig.as_ref() })
                .collect();
            oxy_io::export_fbx(&path, &parts, &armature_name)
                .map(|stats| JobResult::FbxExported(path, stats, used_base))
                .map_err(|error| error.to_string())
        });
    }
}
