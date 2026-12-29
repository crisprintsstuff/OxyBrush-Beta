//! Command palette (Ctrl+K) and type-to-pick brush finder (Space).
//!
//! Both use a window with a search field over a list of entries,
//! filtered by a fuzzy match as you type. Up/Down move, Enter runs, Esc
//! closes. Everything in it is also reachable from the menus; the palette
//! is just the fast path for people who know what they want.

use crate::editor::{Editor, Pending};
use crate::tips::Cmd;
use crate::ui::UiAction;
use crate::widgets;
use egui::{RichText, Ui};
use oxy_render::BackgroundStyle;
use oxy_sculpt::{Axis, BrushKind};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    /// Every command, brush, recent file and guide topic.
    Everything,
    /// Brushes only (the Space picker).
    Brushes,
}

/// Open palette state, kept in the editor.
#[derive(Debug, Clone)]
pub struct Palette {
    pub mode: PaletteMode,
    pub query: String,
    pub selected: usize,
    anchor: Option<egui::Rect>,
    first_frame: bool,
}

impl Palette {
    pub fn new(mode: PaletteMode) -> Self {
        Self { mode, query: String::new(), selected: 0, anchor: None, first_frame: true }
    }

    pub fn below(mut self, anchor: egui::Rect) -> Self {
        self.anchor = Some(anchor);
        self
    }
}

/// What an entry does when chosen.
#[derive(Clone)]
pub enum Act {
    Ui(UiAction),
    Run(fn(&mut Editor)),
    Brush(BrushKind),
    /// Apply a named brush preset from the library (RFC 0049).
    Preset(String),
    Recent(PathBuf),
    Guide(usize),
    /// Run command `.1` of in-app plugin `.0` (RFC 0011).
    Plugin(usize, usize),
}

#[derive(Clone)]
pub struct Entry {
    pub label: String,
    /// Shortcut or short explanation, shown dimmed on the right.
    pub detail: String,
    /// Menu location generated from the current menu model.
    pub menu_path: Option<String>,
    /// Extra words that should match but aren't shown.
    pub keywords: &'static str,
    /// Hover text: what it does, and the shortcut when it has one.
    pub tooltip: String,
    pub act: Act,
    /// The command it runs, for entries that are one (the macOS menu bar
    /// finds commands by it).
    pub cmd: Option<Cmd>,
}

fn cmd(ed: &Editor, id: Cmd, keywords: &'static str, f: fn(&mut Editor)) -> Entry {
    let detail = id.shortcut_in(&ed.keymap);
    let tooltip = id.tip_in(&ed.keymap);
    Entry { label: id.label().into(), detail, menu_path: None, keywords, tooltip, act: Act::Run(f), cmd: Some(id) }
}

fn ui_cmd(ed: &Editor, id: Cmd, keywords: &'static str, a: UiAction) -> Entry {
    let detail = id.shortcut_in(&ed.keymap);
    let tooltip = id.tip_in(&ed.keymap);
    Entry { label: id.label().into(), detail, menu_path: None, keywords, tooltip, act: Act::Ui(a), cmd: Some(id) }
}

/// Every command the palette offers (menus have the same actions).
fn commands(ed: &Editor) -> Vec<Entry> {
    let mut list = commands_always(ed);
    if ed.send_back_available() {
        list.insert(4, cmd(ed, Cmd::SendBack, "oxycharacter character link return export morph", Editor::send_back));
    }
    list
}

fn commands_always(ed: &Editor) -> Vec<Entry> {
    vec![
        ui_cmd(ed, Cmd::Open, "file project load", UiAction::Open),
        ui_cmd(ed, Cmd::Import, "obj stl file", UiAction::Import),
        ui_cmd(ed, Cmd::Save, "file project", UiAction::Save),
        ui_cmd(ed, Cmd::SaveAs, "file project", UiAction::SaveAs),
        ui_cmd(ed, Cmd::Export, "obj stl gltf glb ply print file", UiAction::Export),
        cmd(ed, Cmd::NewSphere, "file document start", |e| e.request(Pending::New("sphere"))),
        cmd(ed, Cmd::NewCube, "file document start", |e| e.request(Pending::New("cube"))),
        cmd(ed, Cmd::NewPlane, "file document start", |e| e.request(Pending::New("plane"))),
        cmd(ed, Cmd::NewHumanFemale, "file document start body figure woman base mesh character anatomy", |e| {
            e.request(Pending::New("human_female"))
        }),
        cmd(ed, Cmd::NewHumanMale, "file document start body figure man base mesh character anatomy", |e| {
            e.request(Pending::New("human_male"))
        }),
        cmd(ed, Cmd::NewEmpty, "file document start empty blank nothing", |e| e.request(Pending::New("empty"))),
        cmd(ed, Cmd::Undo, "edit", Editor::undo),
        cmd(ed, Cmd::Redo, "edit", Editor::redo),
        cmd(ed, Cmd::ReplayLastStroke, "stroke replay repeat again last stamp", |e| {
            e.replay_last_stroke();
        }),
        cmd(ed, Cmd::LastStrokeAsCurve, "stroke curve edit reshape fix last convert", |e| {
            e.reopen_last_stroke(crate::editor::LastStrokeAs::Curve)
        }),
        cmd(ed, Cmd::LastStrokeAsCurveMove, "stroke curve move bend path last", |e| {
            e.reopen_last_stroke(crate::editor::LastStrokeAs::CurveMove)
        }),
        cmd(ed, Cmd::LastStrokeAsTube, "stroke tube path pipe last", |e| {
            e.reopen_last_stroke(crate::editor::LastStrokeAs::Tube)
        }),
        cmd(ed, Cmd::UndoPiece, "edit piece object only selective", Editor::undo_piece),
        cmd(ed, Cmd::RedoPiece, "edit piece object only selective", Editor::redo_piece),
        cmd(ed, Cmd::CopyPiece, "pieces edit clipboard copy", |e| {
            e.copy_pieces();
        }),
        cmd(ed, Cmd::PastePiece, "pieces edit clipboard paste", |e| {
            e.paste_pieces();
        }),
        cmd(ed, Cmd::AddText, "pieces add text font lettering extrusion", crate::svg_ui::start_text),
        ui_cmd(
            ed,
            Cmd::AddGnm,
            "pieces add oxyform google gnm anatomy height build npz human head body face sliders expression identity",
            UiAction::LoadGnm(crate::gnm_ui::Request::Add),
        ),
        ui_cmd(
            ed,
            Cmd::EditGnm,
            "pieces edit oxyform google gnm anatomy height build npz saved sliders expression identity",
            UiAction::LoadGnm(crate::gnm_ui::Request::Edit),
        ),
        cmd(ed, Cmd::AddSvg, "pieces add svg vector paths extrusion", |e| e.request_import_svg = true),
        cmd(ed, Cmd::AddSphere, "pieces primitive", |e| e.open_primitive("sphere")),
        cmd(ed, Cmd::AddCube, "pieces primitive", |e| e.open_primitive("cube")),
        cmd(ed, Cmd::AddPlane, "pieces primitive", |e| e.open_primitive("plane")),
        cmd(ed, Cmd::AddHumanFemale, "pieces body figure woman base mesh character", |e| {
            e.add_primitive("human_female")
        }),
        cmd(ed, Cmd::AddHumanMale, "pieces body figure man base mesh character", |e| e.add_primitive("human_male")),
        cmd(ed, Cmd::AddCylinder, "pieces primitive tube", |e| e.open_primitive("cylinder")),
        cmd(ed, Cmd::AddCone, "pieces primitive", |e| e.open_primitive("cone")),
        cmd(ed, Cmd::AddTorus, "pieces primitive ring donut", |e| e.open_primitive("torus")),
        cmd(ed, Cmd::AddDisc, "pieces primitive disc disk circle round plate washer ring slice pie", |e| {
            e.open_primitive("disc")
        }),
        cmd(ed, Cmd::SubdivideMasked, "subdivide masked local partial area region resolution detail more faces", |e| {
            e.subdivide_masked()
        }),
        cmd(ed, Cmd::EdgeLoopMask, "edge loop mask border support loop hard surface crease crisp sharp panel", |e| {
            e.edge_loop_masked()
        }),
        cmd(ed, Cmd::AddTube, "pieces tube pipe horn tentacle curve path sweep", |e| e.start_tube()),
        cmd(ed, Cmd::AddSpheres, "pieces oxyspheres spheres armature base mesh block out figure character", |e| {
            e.start_spheres()
        }),
        cmd(ed, Cmd::EditSpheres, "pieces oxyspheres spheres armature edit again reshape", |e| e.edit_spheres()),
        cmd(ed, Cmd::EditTube, "pieces tube edit change reshape again path thickness", |e| e.edit_tube()),
        cmd(ed, Cmd::Duplicate, "pieces copy", |e| e.duplicate_active(None)),
        cmd(ed, Cmd::MirrorDuplicate, "pieces copy symmetry", |e| e.duplicate_active(Some(Axis::X))),
        cmd(ed, Cmd::MirrorDuplicateY, "pieces copy symmetry", |e| e.duplicate_active(Some(Axis::Y))),
        cmd(ed, Cmd::MirrorDuplicateZ, "pieces copy symmetry", |e| e.duplicate_active(Some(Axis::Z))),
        cmd(ed, Cmd::DuplicateLinked, "pieces copy instance linked clone", |e| e.duplicate_linked(None)),
        cmd(ed, Cmd::MirrorDuplicateLinked, "pieces copy instance clone symmetry", |e| {
            e.duplicate_linked(Some(Axis::X))
        }),
        cmd(ed, Cmd::MirrorDuplicateLinkedY, "pieces copy instance clone symmetry", |e| {
            e.duplicate_linked(Some(Axis::Y))
        }),
        cmd(ed, Cmd::MirrorDuplicateLinkedZ, "pieces copy instance clone symmetry", |e| {
            e.duplicate_linked(Some(Axis::Z))
        }),
        cmd(ed, Cmd::Unlink, "pieces linked copy instance unlink independent", Editor::unlink_active),
        cmd(ed, Cmd::DeletePiece, "pieces remove", Editor::delete_active),
        cmd(ed, Cmd::Unparent, "pieces unparent detach parent", Editor::unparent_active),
        cmd(ed, Cmd::Solo, "pieces isolate", Editor::solo_active),
        cmd(ed, Cmd::Join, "pieces combine merge attach together one", Editor::join_visible),
        cmd(ed, Cmd::JoinPicked, "pieces combine merge attach together picked selected", Editor::join_picked),
        cmd(ed, Cmd::MergeDown, "pieces join combine below next layer", Editor::merge_down),
        cmd(ed, Cmd::Merge, "pieces union combine fuse remesh voxel", Editor::merge_visible),
        cmd(ed, Cmd::SplitGroups, "pieces separate", |e| e.split_active(false)),
        cmd(ed, Cmd::SplitLoose, "pieces separate islands", |e| e.split_active(true)),
        cmd(ed, Cmd::Lod, "pieces level of detail decimate game", |e| e.make_lod_chain(3)),
        cmd(ed, Cmd::AddLevel, "multires divide detail", Editor::add_level),
        cmd(ed, Cmd::LevelUp, "multires", |e| e.step_level(1)),
        cmd(ed, Cmd::LevelDown, "multires", |e| e.step_level(-1)),
        cmd(ed, Cmd::DeleteHigher, "multires", Editor::delete_higher_levels),
        cmd(ed, Cmd::DeleteLower, "multires", Editor::delete_lower_levels),
        cmd(
            ed,
            Cmd::KeepLevel,
            "multires apply flatten freeze collapse levels dynamic detail",
            Editor::keep_level_only,
        ),
        cmd(
            ed,
            Cmd::RebuildLowerLevel,
            "multires unsubdivide recover coarse lower level catmull clark rebuild",
            Editor::rebuild_lower_level,
        ),
        cmd(ed, Cmd::PrintTools, "3d print printing scale volume hollow drain wall thickness split pins", |e| {
            e.show_print_dialog = true;
            e.update_print_dimensions();
        }),
        cmd(ed, Cmd::Diagnostics, "topology manifold check open edges holes degenerate clean", |e| {
            e.show_diagnostics = true
        }),
        cmd(ed, Cmd::Remesh, "topology rebuild even", Editor::remesh_active),
        cmd(
            ed,
            Cmd::OxyRemesh,
            "oxyremesh oxy remesh auto retopology remesh quads field aligned instant meshes clean topology",
            Editor::oxyremesh_active,
        ),
        cmd(ed, Cmd::OxyRemeshGuides, "quad retopology edge flow draw guides preview", crate::oxyremesh_ui::open),
        cmd(
            ed,
            Cmd::ProjectDetail,
            "project detail reproject shrinkwrap wrap onto surface remesh retopo recovery",
            Editor::project_detail,
        ),
        cmd(ed, Cmd::SubdivideProject, "subdivide project levels transfer detail", crate::subdivide_project_ui::open),
        cmd(ed, Cmd::Retopology, "retopo topology quads low poly manual draw game", Editor::start_retopo),
        cmd(
            ed,
            Cmd::PolyEdit,
            "polygon modeling box extrude inset bevel low poly hard surface faces",
            Editor::start_poly_edit,
        ),
        cmd(ed, Cmd::LivingStrokes, "living strokes layers history fade delete solo edit past stroke", |e| {
            e.living.show = true
        }),
        cmd(
            ed,
            Cmd::DeformWindow,
            "deformation bend twist taper skew inflate polish relax noise spherize squeeze flatten sag layer clear magnify reduce",
            |e| e.show_deform = true,
        ),
        cmd(ed, Cmd::PoseRig, "rig bind pose bones joint skeleton oxyspheres", Editor::open_pose_rig),
        cmd(ed, Cmd::Measure, "measure ruler caliper distance angle length units dimension", crate::measure_ui::open),
        cmd(ed, Cmd::VoxelSculpt, "voxel volume bore drill tunnel cave", crate::sdf_ui::open_voxel),
        cmd(ed, Cmd::ClothFilter, "cloth simulation fabric drape gravity collision garment", Editor::cloth_open),
        cmd(ed, Cmd::ClothBrush, "cloth fabric pull folds wrinkles", Editor::cloth_toggle_brush),
        cmd(ed, Cmd::DenseCloth, "cloth mesh limit dense 24000 250000 triangles", Editor::cloth_toggle_dense),
        cmd(
            ed,
            Cmd::SurfaceNoiseWindow,
            "surface noise noisemaker displace procedural pores grit turbulent cellular octaves seed",
            |e| {
                e.surface_noise_open();
            },
        ),
        cmd(ed, Cmd::SculptPatches, "checkpoint review export import fork collaboration", |e| e.patches.open = true),
        cmd(ed, Cmd::OxyMorph, "oxymorph morph blend sculpt variants fork mix", Editor::oxymorph_open),
        cmd(
            ed,
            Cmd::ScaleCoverWindow,
            "scale cover dino mode scales plates armor scatter instances teardrop spike ridge",
            |e| {
                e.scale_cover_open();
            },
        ),
        cmd(
            ed,
            Cmd::ColorFilterWindow,
            "vertex color filter hue saturation value brightness contrast smooth fill rgb paint",
            |e| e.show_color_filter = true,
        ),
        cmd(ed, Cmd::DeformFit, "unify normalize size centre center scale", Editor::deform_fit_standard_size),
        cmd(ed, Cmd::LiveBoolean, "non-destructive CSG union subtract intersect", crate::live_boolean_ui::open),
        cmd(ed, Cmd::Decimate, "topology reduce polygons triangles simplify", crate::decimate_ui::open),
        cmd(ed, Cmd::SdfModeling, "volume voxel boolean primitives signed distance field", crate::sdf_ui::open),
        cmd(ed, Cmd::NewSdfModel, "pieces add new sdf volume model", crate::sdf_ui::open_new),
        cmd(
            ed,
            Cmd::ConvertMeshToSdf,
            "voxelize sculpt existing mesh to editable signed distance volume",
            crate::sdf_ui::open_mesh,
        ),
        cmd(ed, Cmd::DeleteHidden, "topology visibility", Editor::delete_hidden),
        cmd(ed, Cmd::CaptureAlpha, "alpha stamp screen grab depth height map snapshot", Editor::capture_alpha),
        cmd(ed, Cmd::ExportAlpha, "alpha save png image height map 2d edit", |e| e.request_export_alpha = true),
        cmd(ed, Cmd::CloseHoles, "topology fill cap watertight print gap boundary", Editor::close_holes),
        cmd(ed, Cmd::SplitHidden, "topology visibility separate piece", Editor::split_hidden),
        cmd(ed, Cmd::SymmetrizePosX, "mirror weld symmetric copy half side", |e| e.symmetrize(0, true)),
        cmd(ed, Cmd::SymmetrizeNegX, "mirror weld symmetric copy half side", |e| e.symmetrize(0, false)),
        cmd(ed, Cmd::SplitMasked, "mask unmasked separate piece detach", Editor::split_masked),
        cmd(ed, Cmd::GroupVisible, "face groups", |e| e.edit_faces("Group visible", oxy_mesh::Mesh::group_visible)),
        cmd(ed, Cmd::GroupFromMask, "face groups", |e| {
            e.edit_faces("Group from mask", oxy_mesh::Mesh::group_from_mask)
        }),
        cmd(ed, Cmd::GroupIslands, "face groups loose parts", |e| {
            e.edit_faces("Group by islands", oxy_mesh::Mesh::groups_from_islands)
        }),
        cmd(ed, Cmd::ShowAll, "visibility unhide", |e| e.edit_faces("Show all", oxy_mesh::Mesh::show_all)),
        cmd(ed, Cmd::HideMasked, "visibility masking", |e| e.edit_faces("Hide masked", oxy_mesh::Mesh::hide_masked)),
        cmd(ed, Cmd::InvertVisibility, "hide show", |e| {
            e.edit_faces("Invert visibility", oxy_mesh::Mesh::invert_visibility)
        }),
        cmd(ed, Cmd::InvertMask, "masking", Editor::invert_mask),
        cmd(ed, Cmd::FillMask, "masking all whole everything", Editor::fill_mask),
        cmd(ed, Cmd::ClearMask, "masking", Editor::clear_mask),
        cmd(ed, Cmd::ExtractMask, "masking extract solidify piece new shell", Editor::begin_extract),
        cmd(ed, Cmd::BlurMask, "masking soften", |e| e.edit_mesh_mask("Blur mask", |m| m.blur_mask(1))),
        cmd(ed, Cmd::SharpenMask, "masking", |e| e.edit_mesh_mask("Sharpen mask", oxy_mesh::Mesh::sharpen_mask)),
        cmd(ed, Cmd::MaskCavities, "masking concave creases", |e| {
            e.edit_mesh_mask("Mask cavities", |m| m.mask_by_curvature(true))
        }),
        cmd(ed, Cmd::MaskPeaks, "masking convex ridges", |e| {
            e.edit_mesh_mask("Mask peaks", |m| m.mask_by_curvature(false))
        }),
        cmd(ed, Cmd::MaskBorder, "masking edge boundary outline open hole hidden", Editor::mask_border),
        cmd(ed, Cmd::MaskGroupBorders, "masking face groups boundary edges seams", Editor::mask_group_borders),
        cmd(ed, Cmd::ShowMask, "masking view", |e| e.view.show_mask = !e.view.show_mask),
        cmd(ed, Cmd::GizmoAll, "gizmo pose transform move rotate scale all combined", |e| {
            e.toggle_gizmo(crate::pose::GizmoMode::Combined)
        }),
        cmd(ed, Cmd::GizmoMove, "gizmo pose translate", |e| e.toggle_gizmo(crate::pose::GizmoMode::Move)),
        cmd(ed, Cmd::GizmoRotate, "gizmo pose turn", |e| e.toggle_gizmo(crate::pose::GizmoMode::Rotate)),
        cmd(ed, Cmd::GizmoScale, "gizmo pose resize", |e| e.toggle_gizmo(crate::pose::GizmoMode::Scale)),
        cmd(ed, Cmd::GizmoMirrorX, "transform flip symmetry", |e| e.mirror_gizmo(0)),
        cmd(ed, Cmd::GizmoMirrorY, "transform flip upside down", |e| e.mirror_gizmo(1)),
        cmd(ed, Cmd::GizmoMirrorZ, "transform flip", |e| e.mirror_gizmo(2)),
        cmd(ed, Cmd::GizmoGround, "transform floor drop y zero rest", Editor::put_on_ground),
        cmd(ed, Cmd::GizmoCenter, "transform center middle origin zero", Editor::center_at_origin),
        cmd(ed, Cmd::FillColor, "paint vertex color", |e| {
            let c = e.paint_color;
            e.edit_color("Fill color", |m| m.fill_color(c, 1.0))
        }),
        cmd(ed, Cmd::FillCavities, "paint vertex color dirt", |e| {
            let c = e.paint_color;
            e.edit_color("Fill cavities", |m| m.fill_color_by_curvature(c, 1.0, true))
        }),
        cmd(ed, Cmd::FillPeaks, "paint vertex color edges", |e| {
            let c = e.paint_color;
            e.edit_color("Fill peaks", |m| m.fill_color_by_curvature(c, 1.0, false))
        }),
        cmd(ed, Cmd::ClearColor, "paint vertex color remove", |e| {
            e.edit_color("Clear color", oxy_mesh::Mesh::clear_color)
        }),
        cmd(ed, Cmd::RadialSymmetry, "rotation repeat copies axis", |e| e.show_symmetry = true),
        cmd(ed, Cmd::SymX, "mirror", |e| e.toggle_symmetry(oxy_sculpt::Axis::X)),
        cmd(ed, Cmd::SymY, "mirror", |e| e.toggle_symmetry(oxy_sculpt::Axis::Y)),
        cmd(ed, Cmd::SymZ, "mirror", |e| e.toggle_symmetry(oxy_sculpt::Axis::Z)),
        cmd(ed, Cmd::RaiseCarve, "invert direction", |e| e.carve = !e.carve),
        cmd(ed, Cmd::Frame, "view camera zoom fit", Editor::frame),
        cmd(ed, Cmd::SizeOnModel, "brush radius scene world units zoom scale dynamic", |e| {
            let on = !e.radius_on_model;
            e.set_radius_on_model(on);
        }),
        cmd(ed, Cmd::ZoomIn, "view camera closer magnify plus", |e| e.zoom_view(1.0)),
        cmd(ed, Cmd::ZoomOut, "view camera further minus", |e| e.zoom_view(-1.0)),
        cmd(ed, Cmd::Front, "view camera", |e| e.camera.snap(0.0, 0.0)),
        cmd(ed, Cmd::Back, "view camera", |e| e.camera.snap(std::f32::consts::PI, 0.0)),
        cmd(ed, Cmd::Left, "view camera side", |e| e.camera.snap(-std::f32::consts::FRAC_PI_2, 0.0)),
        cmd(ed, Cmd::Right, "view camera side", |e| e.camera.snap(std::f32::consts::FRAC_PI_2, 0.0)),
        cmd(ed, Cmd::Top, "view camera", |e| e.camera.snap(0.0, 1.55)),
        cmd(ed, Cmd::Bottom, "view camera", |e| e.camera.snap(0.0, -1.55)),
        cmd(ed, Cmd::Ortho, "view camera perspective", |e| e.camera.orthographic = !e.camera.orthographic),
        cmd(ed, Cmd::FocalLengthWindow, "view camera lens fov field of view mm", |e| e.show_focal_length = true),
        cmd(ed, Cmd::Focal18, "wide view camera lens fov", |e| e.set_focal_mm(18.0)),
        cmd(ed, Cmd::Focal35, "view camera lens fov", |e| e.set_focal_mm(35.0)),
        cmd(ed, Cmd::Focal50, "natural view camera lens fov", |e| e.set_focal_mm(50.0)),
        cmd(ed, Cmd::Focal85, "view camera lens fov", |e| e.set_focal_mm(85.0)),
        cmd(ed, Cmd::Focal135, "telephoto view camera lens fov", |e| e.set_focal_mm(135.0)),
        cmd(ed, Cmd::ResetFocal, "view camera lens fov default", Editor::reset_focal_length),
        cmd(ed, Cmd::GroupColors, "view", |e| e.view.show_groups = !e.view.show_groups),
        cmd(ed, Cmd::Shading, "view ambient occlusion cavity", Editor::toggle_shading),
        cmd(ed, Cmd::FlatShading, "view faceted polygons smooth", |e| e.view.flat_shading = !e.view.flat_shading),
        cmd(ed, Cmd::InactiveGrey, "inactive pieces grey dim desaturate", |e| {
            e.view.inactive_look = oxy_render::InactiveLook::GreyOut
        }),
        cmd(ed, Cmd::InactiveDarken, "inactive pieces darken dim dark", |e| {
            e.view.inactive_look = oxy_render::InactiveLook::Darken
        }),
        cmd(ed, Cmd::InactiveTint, "inactive pieces tint color colour overlay", |e| {
            e.view.inactive_look = oxy_render::InactiveLook::Tint
        }),
        cmd(ed, Cmd::InactiveOff, "inactive pieces true material off overlay none", |e| {
            e.view.inactive_look = oxy_render::InactiveLook::Off
        }),
        cmd(
            ed,
            Cmd::ShowVertexColor,
            "view vertex color colour paint hide show polypaint clay",
            Editor::toggle_vertex_color,
        ),
        cmd(ed, Cmd::DynDetail, "dynamic detail topology dyntopo adaptive triangles refine", |e| {
            e.dyntopo = !e.dyntopo
        }),
        cmd(ed, Cmd::LightViewport, "lights lighting shadows sun lamp viewport shading", |e| {
            e.view.lighting.enabled = !e.view.lighting.enabled
        }),
        cmd(ed, Cmd::LightsWindow, "lights lighting shadows sun spot lamp setup", |e| e.show_lights = true),
        cmd(ed, Cmd::FloorGrid, "view floor ground grid plane orientation", |e| e.floor_grid = !e.floor_grid),
        cmd(ed, Cmd::Wireframe, "view polygon edges lines mesh overlay", |e| e.view.wireframe = !e.view.wireframe),
        cmd(ed, Cmd::WireframeWindow, "view polygon edges lines mesh overlay color opacity settings", |e| {
            e.show_wireframe = true
        }),
        cmd(ed, Cmd::ResetWireframeColor, "view wireframe color reset default slate", |e| {
            e.view.wireframe_color = oxy_render::ViewSettings::default().wireframe_color;
            e.status = "Wireframe color reset to default".into();
        }),
        cmd(ed, Cmd::ThemeWindow, "settings visual theme accent color appearance corner rounding scale look", |e| {
            e.open_theme(crate::editor::ThemeTab::Themes)
        }),
        cmd(
            ed,
            Cmd::Preferences,
            "settings preferences options configure plugins theme appearance keymap updates",
            |e| {
                e.open_settings(crate::editor::SettingsTab::General);
            },
        ),
        cmd(ed, Cmd::RunScript, "plugins python script execute run api macro", |e| {
            e.request_run_script = true;
        }),
        cmd(ed, Cmd::BackgroundWindow, "view color picker backdrop theme", |e| {
            e.open_theme(crate::editor::ThemeTab::Colors)
        }),
        cmd(ed, Cmd::BackgroundGradient, "view color backdrop", |e| e.set_background_style(BackgroundStyle::Gradient)),
        cmd(ed, Cmd::BackgroundFlat, "view color backdrop solid", |e| e.set_background_style(BackgroundStyle::Flat)),
        cmd(ed, Cmd::ResetBackground, "view color default backdrop", Editor::reset_background),
        cmd(ed, Cmd::AlignCursor, "view brush cursor ring normal tangent", |e| e.toggle_surface_cursor()),
        cmd(ed, Cmd::LoadMatcap, "material image custom", |e| e.request_load_matcap = true),
        cmd(ed, Cmd::OrbitAroundCursor, "navigation orbit pivot rotate around cursor pointer point camera", |e| {
            e.orbit_around = crate::settings::OrbitAround::Cursor
        }),
        cmd(ed, Cmd::OrbitAroundStroke, "navigation orbit pivot rotate around stroke camera", |e| {
            e.orbit_around = crate::settings::OrbitAround::LastStroke
        }),
        cmd(ed, Cmd::OrbitAroundCentre, "navigation orbit pivot rotate around centre center middle camera", |e| {
            e.orbit_around = crate::settings::OrbitAround::Centre
        }),
        cmd(ed, Cmd::StrokeFromEmpty, "navigation orbit middle mouse", |e| e.stroke_from_empty = !e.stroke_from_empty),
        cmd(ed, Cmd::Panels, "view interface", |e| e.show_panels = !e.show_panels),
        cmd(ed, Cmd::SettingsPanel, "view interface inspector sidebar side panel right", |e| e.toggle_settings_panel()),
        cmd(ed, Cmd::Shortcuts, "help keys keyboard", |e| e.show_shortcuts = true),
        cmd(ed, Cmd::Keymap, "help keys hotkeys mouse navigation rebind", |e| e.show_keymap = true),
        cmd(ed, Cmd::Guide, "help manual documentation", |e| e.guide.open = true),
        cmd(ed, Cmd::Welcome, "help start", |e| e.show_welcome = true),
        Entry {
            label: "Theme: Sculptor".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style dark sculptor clay charcoal tactile cards sliders appearance",
            tooltip: "Tactile studio with dark charcoal panels, concentric clay sliders and card brush tiles".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Sculptor;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Sculptor".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Studio".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style dark studio flat neutral appearance",
            tooltip: "Switch to the flat neutral Studio theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Studio;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Studio".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Graphite".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style dark graphite appearance",
            tooltip: "Switch to neutral dark Graphite theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Graphite;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Graphite".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Matte".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style dark matte workstation appearance",
            tooltip: "Matte dark panels with clearly visible buttons".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Matte;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Matte".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Midnight".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style dark midnight navy blue glass pill appearance",
            tooltip: "Deep navy glass panels with thin blue outlines".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Midnight;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Midnight".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Charcoal".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style dark charcoal oled black appearance",
            tooltip: "Switch to OLED deep dark Charcoal theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Charcoal;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Charcoal".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Slate".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style slate blue cool dark appearance",
            tooltip: "Switch to cool slate blue-gray theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::Slate;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Slate".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Warm Umber".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style warm umber clay dark appearance",
            tooltip: "Switch to warm sculpting studio umber theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::WarmUmber;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Warm Umber".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: Studio Light".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style light bright appearance",
            tooltip: "Switch to clean bright Studio Light theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::StudioLight;
                e.theme_mix = Default::default();
                e.high_contrast = false;
                e.status = "Theme: Studio Light".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Theme: High Contrast".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "theme style high contrast black white accessibility",
            tooltip: "Switch to High Contrast theme".into(),
            act: Act::Run(|e| {
                e.theme = crate::settings::ThemePreset::HighContrast;
                e.theme_mix = Default::default();
                e.high_contrast = true;
                e.status = "Theme: High Contrast".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Terracotta".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color clay terracotta orange",
            tooltip: "Switch accent color to Terracotta clay".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Terracotta;
                e.status = "Accent: Terracotta".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Tangerine".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color orange tangerine highlight",
            tooltip: "Switch the accent color to tangerine orange".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Tangerine;
                e.status = "Accent: Tangerine".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Cyan".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color cyan blue electric",
            tooltip: "Switch accent color to Electric Cyan".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Cyan;
                e.status = "Accent: Cyan".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Emerald".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color emerald green mint",
            tooltip: "Switch accent color to Emerald Mint".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Emerald;
                e.status = "Accent: Emerald".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Amber".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color amber gold yellow",
            tooltip: "Switch accent color to Golden Amber".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Amber;
                e.status = "Accent: Amber".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Crimson".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color crimson red ruby",
            tooltip: "Switch accent color to Vivid Crimson".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Crimson;
                e.status = "Accent: Crimson".into();
            }),
            cmd: None,
        },
        Entry {
            label: "Accent: Violet".into(),
            detail: String::new(),
            menu_path: None,
            keywords: "accent color violet purple",
            tooltip: "Switch accent color to Studio Violet".into(),
            act: Act::Run(|e| {
                e.accent = crate::settings::AccentPreset::Violet;
                e.status = "Accent: Violet".into();
            }),
            cmd: None,
        },
        cmd(ed, Cmd::CheckUpdates, "help version", |e| {
            e.updater.show_window = true;
            if !e.updater.managed_by_flatpak() {
                e.updater.check(crate::updates::now_secs());
            }
        }),
        cmd(ed, Cmd::Revert, "revert reload saved discard changes undo all file", Editor::revert),
        cmd(ed, Cmd::CloseProject, "close project document file", |e| e.request(Pending::Close)),
        cmd(ed, Cmd::NewTab, "tab new document project open", Editor::request_new_tab),
        cmd(ed, Cmd::CloseTab, "tab close document project", |e| e.request_close_tab(e.active_document)),
        cmd(ed, Cmd::NextTab, "tab next switch cycle", Editor::next_tab),
        cmd(ed, Cmd::PrevTab, "tab previous switch cycle", Editor::prev_tab),
        cmd(ed, Cmd::ReopenClosedTab, "tab reopen restore closed project", |e| {
            e.reopen_closed_tab();
        }),
        cmd(ed, Cmd::Quit, "exit close", |e| e.request(Pending::Quit)),
        cmd(ed, Cmd::ClearGroups, "groups face groups polygroups remove reset", |e| {
            e.edit_faces("Clear groups", |m| m.set_groups(vec![0; m.triangle_count()]))
        }),
        cmd(ed, Cmd::GrowVisible, "visibility show more expand", |e| {
            e.edit_faces("Grow visible", |m| m.grow_visible(true))
        }),
        cmd(ed, Cmd::GrowAllVisible, "visibility show connected mesh island", |e| {
            e.edit_faces("Grow all visibility", oxy_mesh::Mesh::grow_all_visible)
        }),
        cmd(ed, Cmd::ShrinkVisible, "visibility show less contract", |e| {
            e.edit_faces("Shrink visible", |m| m.grow_visible(false))
        }),
        cmd(ed, Cmd::GrowMask, "masking expand dilate", |e| e.edit_mesh_mask("Grow mask", |m| m.grow_mask(true))),
        cmd(ed, Cmd::GrowAllMask, "mask connected mesh island", |e| {
            e.edit_mesh_mask("Grow all mask", oxy_mesh::Mesh::grow_all_mask)
        }),
        cmd(ed, Cmd::ShrinkMask, "masking contract erode", |e| e.edit_mesh_mask("Shrink mask", |m| m.grow_mask(false))),
        cmd(ed, Cmd::PaintBrush, "vertex color colour paint brush", |e| e.brush_kind = BrushKind::Paint),
        cmd(ed, Cmd::SubdivideOnce, "subdivide single mesh divide resolution no levels", |e| {
            e.subdivide(e.subdivision_smooth)
        }),
        cmd(ed, Cmd::Palette, "commands search find run", |e| e.palette = Some(Palette::new(PaletteMode::Everything))),
        cmd(ed, Cmd::FindBrush, "brush pick search find", |e| e.palette = Some(Palette::new(PaletteMode::Brushes))),
        cmd(ed, Cmd::ResetCurrentBrush, "restore factory brush defaults", Editor::reset_current_brush),
        cmd(ed, Cmd::ResetAllBrushes, "restore factory brush defaults", |e| e.confirm_reset_brushes = true),
        cmd(ed, Cmd::CopyPerformanceReport, "diagnostics memory ram vram GPU dense mesh benchmark", |e| {
            e.copy_performance_report = true;
        }),
    ]
}

/// Run the palette's entry for command `id`, as choosing it in the palette
/// does. RETURNS: None when the palette has no entry for it; otherwise
/// what the platform layer must still do (a file dialog), if anything.
pub fn run_cmd(ed: &mut Editor, id: Cmd) -> Option<Option<UiAction>> {
    let act = commands(ed).into_iter().find(|e| e.cmd == Some(id))?.act;
    Some(run(ed, act))
}

fn brush_entries(ed: &Editor, prefix: &str) -> Vec<Entry> {
    ed.brush_order
        .iter()
        .map(|&k| Entry {
            label: format!("{prefix}{}", k.label()),
            detail: ed.number_key(k).unwrap_or_default(),
            menu_path: None,
            keywords: widgets::brush_description(k),
            tooltip: crate::tips::brush_tip(k, ed.number_key(k).as_deref()),
            act: Act::Brush(k),
            cmd: None,
        })
        .collect()
}

fn preset_entries(ed: &Editor) -> Vec<Entry> {
    let mut names: Vec<(String, BrushKind, bool)> =
        ed.presets.iter().map(|p| (p.name.clone(), p.kind, ed.is_favorite_preset(&p.name))).collect();
    names.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    names
        .into_iter()
        .map(|(name, kind, fav)| Entry {
            label: format!("Preset: {name}"),
            detail: if fav { "★".into() } else { String::new() },
            menu_path: None,
            keywords: "preset brush favourite favorite saved",
            tooltip: format!("Apply the saved “{name}” brush preset ({}).", kind.label()),
            act: Act::Preset(name),
            cmd: None,
        })
        .collect()
}

/// All entries for a mode, in their unfiltered order.
pub fn entries(ed: &Editor, mode: PaletteMode) -> Vec<Entry> {
    match mode {
        PaletteMode::Brushes => {
            let mut v = brush_entries(ed, "");
            v.extend(preset_entries(ed));
            v
        }
        PaletteMode::Everything => {
            let mut v = commands(ed);
            let mut paths = crate::menu_model::command_paths(ed);
            for entry in &mut v {
                entry.menu_path = entry.cmd.and_then(|id| paths.remove(&id));
            }
            v.extend(brush_entries(ed, "Brush: "));
            v.extend(preset_entries(ed));
            v.extend(ed.recent_files.iter().map(|p| Entry {
                label: format!(
                    "Open recent: {}",
                    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
                ),
                detail: String::new(),
                menu_path: None,
                keywords: "file",
                tooltip: crate::tips::recent_tip(p),
                act: Act::Recent(p.clone()),
                cmd: None,
            }));
            for (i, p) in ed.wasm_plugins.iter().enumerate() {
                let Some(plugin) = &p.plugin else { continue };
                for (k, c) in plugin.manifest.commands.iter().enumerate() {
                    v.push(Entry {
                        label: format!("Plugin: {} — {}", p.name, c.button_label()),
                        detail: String::new(),
                        menu_path: None,
                        keywords: "plugin wasm",
                        tooltip: if p.description.is_empty() {
                            format!("Run the {} plugin's {} command.", p.name, c.button_label())
                        } else {
                            p.description.clone()
                        },
                        act: Act::Plugin(i, k),
                        cmd: None,
                    });
                }
            }
            v.extend(crate::guide::TOPICS.iter().enumerate().map(|(i, t)| Entry {
                label: format!("Guide: {}", t.title),
                detail: String::new(),
                menu_path: None,
                keywords: t.keywords,
                tooltip: format!("Open the guide topic “{}”.", t.title),
                act: Act::Guide(i),
                cmd: None,
            }));
            v
        }
    }
}

/// Fuzzy match: every query character must appear in order. Higher is
/// better; consecutive characters and matches at word starts score more,
/// so "sv" finds "Save" before "Solo piece / show all".
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut score = 0;
    let mut qi = 0;
    let mut prev: Option<usize> = None;
    for (ti, &c) in t.iter().enumerate() {
        if qi < q.len() && c == q[qi] {
            let word_start = ti == 0 || !t[ti - 1].is_alphanumeric();
            score += 1;
            if word_start {
                score += 8;
            }
            if prev == Some(ti.wrapping_sub(1)) {
                score += 5;
            }
            if ti == 0 {
                score += 4;
            }
            prev = Some(ti);
            qi += 1;
        }
    }
    // Shorter texts win ties: "Save" before "Save as…".
    (qi == q.len()).then(|| score * 4 - t.len().min(60) as i32 / 4)
}

/// Entries matching `query`, best first. The label counts fully; hidden
/// keywords and menu paths are weaker matches.
pub fn ranked(entries: Vec<Entry>, query: &str) -> Vec<Entry> {
    if query.trim().is_empty() {
        return entries;
    }
    let path_query = query.replace(['>', '›'], " ");
    let mut scored: Vec<(i32, usize, Entry)> = entries
        .into_iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let s = fuzzy_score(query, &e.label)
                .or_else(|| e.menu_path.as_deref().is_some_and(|path| words_match(&path_query, path)).then_some(-900))
                .or_else(|| words_match(query, e.keywords).then_some(-1000))
                .or_else(|| words_match(query, &e.label).then_some(-1100))?;
            Some((s, i, e))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, e)| e).collect()
}

/// Every query word is a prefix of some word in `text`.
fn words_match(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let mut any = false;
    for q in query.to_lowercase().split_whitespace() {
        any = true;
        if !words.iter().any(|w| w.starts_with(q)) {
            return false;
        }
    }
    any
}

/// Run an entry. Returns an action for the platform layer, if any.
pub fn run(ed: &mut Editor, act: Act) -> Option<UiAction> {
    match act {
        Act::Ui(a) => return Some(a),
        Act::Run(f) => f(ed),
        Act::Plugin(i, k) => ed.run_wasm_plugin(i, k),
        Act::Brush(k) => {
            ed.brush_kind = k;
            ed.status = format!("{} brush", k.label());
        }
        Act::Preset(name) => {
            if let Some(p) = ed.presets.iter().find(|p| p.name == name).cloned() {
                ed.apply_preset(&p);
            } else {
                ed.status = format!("No preset named \"{name}\"");
            }
        }
        Act::Recent(p) => ed.open_recent(&p),
        Act::Guide(i) => {
            ed.guide.open = true;
            ed.guide.topic = i;
            ed.guide.query.clear();
        }
    }
    None
}

/// Draw the palette if it is open.
pub fn window(ctx: &egui::Context, ed: &mut Editor) -> Option<UiAction> {
    let mut p = ed.palette.take()?;
    let (down, up, enter, esc) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowDown),
            i.key_pressed(egui::Key::ArrowUp),
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if esc {
        return None;
    }
    let mut chosen = None;

    let (title, hint) = match p.mode {
        PaletteMode::Everything => ("Commands", "Type a command, brush, file or guide topic…"),
        PaletteMode::Brushes => ("Brushes", "Type a brush name…"),
    };
    let screen = ctx.content_rect();
    let width = 460.0_f32.min(screen.width() - 32.0);
    let frame = egui::Frame::window(&ctx.global_style());
    let window = egui::Window::new(title)
        .frame(frame)
        .id(egui::Id::unique("command_palette"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .fixed_size(egui::vec2(width, 0.0));
    let window = if let Some(anchor) = p.anchor {
        let x = (anchor.right() - width).clamp(screen.left() + 12.0, screen.right() - width - 12.0);
        window.fixed_pos(egui::pos2(x, anchor.bottom() + 6.0))
    } else {
        window.anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 72.0))
    };
    window.show(ctx, |ui| {
        let brush_finder = p.mode == PaletteMode::Brushes;
        let available_height = screen.bottom() - ui.next_widget_position().y - frame.total_margin().bottom;
        ui.set_max_height(available_height.max(0.0));
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong());
            ui.label(RichText::new("Up/Down move · Enter choose · Esc close").weak().small());
        });
        let before = p.query.clone();
        let r = crate::tips::hover(
            ui.add(egui::TextEdit::singleline(&mut p.query).hint_text(hint).desired_width(f32::INFINITY)),
            crate::tips::plain::PALETTE_SEARCH,
        );
        r.request_focus();
        // The Space that opened the brush picker must not land in the field.
        if p.query.starts_with(' ') {
            p.query = p.query.trim_start().to_owned();
        }
        let query_changed = p.query != before;
        if query_changed {
            p.selected = 0;
        }
        let list = ranked(entries(ed, p.mode), &p.query);
        if down {
            p.selected = p.selected.saturating_add(1);
        }
        if up {
            p.selected = p.selected.saturating_sub(1);
        }
        p.selected = p.selected.min(list.len().saturating_sub(1));
        if enter {
            chosen = list.get(p.selected).cloned();
        }
        ui.add_space(4.0);
        if list.is_empty() {
            ui.label(RichText::new("Nothing matches").weak());
        }
        let first_frame = std::mem::take(&mut p.first_frame);
        let reveal_selection = first_frame || query_changed || up || down;
        let height = if brush_finder { f32::INFINITY } else { 360.0 };
        egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
            for (i, e) in list.iter().enumerate() {
                let selected = i == p.selected;
                let row = entry_row(ui, e, selected);
                if selected && reveal_selection {
                    row.scroll_to_me(None);
                }
                if row.clicked() {
                    chosen = Some(e.clone());
                }
            }
        });
    });
    if chosen.is_none() {
        ed.palette = Some(p);
    }
    chosen.and_then(|e| run(ed, e.act))
}

fn entry_row(ui: &mut Ui, e: &Entry, selected: bool) -> egui::Response {
    let h = if e.menu_path.is_some() { 42.0 } else { 26.0 };
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    let accessible_label = e.menu_path.as_ref().map_or_else(|| e.label.clone(), |path| format!("{}, {path}", e.label));
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, accessible_label.as_str()));
    if !ui.is_rect_visible(rect) {
        return r;
    }

    let v = ui.visuals();
    let painter = ui.painter().with_clip_rect(rect);
    if selected || r.hovered() {
        painter.rect_filled(
            rect,
            crate::widgets::rounding(4.0),
            if selected { v.selection.bg_fill } else { v.widgets.hovered.bg_fill },
        );
    }
    let text_color = v.text_color();
    let secondary_color = if selected { text_color.gamma_multiply(0.85) } else { v.weak_text_color() };
    let title_font = egui::TextStyle::Body.resolve(ui.style());
    let small_font = egui::TextStyle::Small.resolve(ui.style());
    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    let title_y = if e.menu_path.is_some() { rect.top() + 12.0 } else { rect.center().y };
    let title_right = if e.detail.is_empty() {
        right
    } else {
        let detail = painter.layout_no_wrap(e.detail.clone(), small_font.clone(), secondary_color);
        let x = right - detail.size().x;
        painter.galley(egui::pos2(x, title_y - detail.size().y * 0.5), detail, secondary_color);
        x - 8.0
    };
    let draw_line = |text: &str, font_id, color, y, max_width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font_id, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
        let galley = painter.layout_job(job);
        painter.galley(egui::pos2(left, y - galley.size().y * 0.5), galley, color);
    };
    draw_line(&e.label, title_font, text_color, title_y, title_right - left);
    if let Some(path) = &e.menu_path {
        draw_line(path, small_font, secondary_color, rect.top() + 30.0, right - left);
        crate::tips::hover(r, format!("{path}\n\n{}", e.tooltip))
    } else {
        crate::tips::hover(r, e.tooltip.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|e| e.label.as_str()).collect()
    }

    #[test]
    fn fuzzy_prefers_word_starts_and_runs() {
        assert!(fuzzy_score("xyz", "Save").is_none());
        assert!(fuzzy_score("save", "Save").unwrap() > fuzzy_score("save", "Save as…").unwrap());
        assert!(fuzzy_score("rem", "Voxel remesh").unwrap() > fuzzy_score("rem", "Group from mask").unwrap_or(-99));
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert!(fuzzy_score("CLAY", "Clay Strips").is_some());
    }

    #[test]
    fn palette_finds_commands_brushes_and_guide_topics() {
        let ed = Editor::default();
        let all = entries(&ed, PaletteMode::Everything);
        assert_eq!(ranked(all.clone(), "save")[0].label, "Save");
        assert_eq!(ranked(all.clone(), "remesh")[0].label, "Voxel remesh");
        assert_eq!(ranked(all.clone(), "brush clay")[0].label, "Brush: Clay");
        // Hidden keywords match too: "polygons" finds Decimate.
        assert!(labels(&ranked(all.clone(), "polygons")).contains(&"Decimate"));
        assert!(labels(&ranked(all.clone(), "guide mask")).iter().any(|l| l.starts_with("Guide: Mask")));
        assert_eq!(ranked(all.clone(), "focal length 85")[0].label, "Focal length 85 mm");
        assert!(labels(&ranked(all, "guide focal")).iter().any(|l| l.contains("Focal length")));

        let brushes = entries(&ed, PaletteMode::Brushes);
        assert_eq!(brushes.len(), BrushKind::ALL.len());
        assert_eq!(ranked(brushes.clone(), "cs")[0].label, "Clay Strips");
        assert_eq!(ranked(brushes.clone(), "sm")[0].label, "Smooth");
        assert_eq!(ranked(brushes, "")[0].label, ed.brush_order[0].label());
    }

    #[test]
    fn menu_paths_are_searchable_and_open_the_existing_commands() {
        let mut ed = Editor::default();
        let all = entries(&ed, PaletteMode::Everything);
        for (query, id, path) in [
            ("pieces > split > masked geometry", Cmd::SplitMasked, "Pieces › Split › Masked geometry"),
            ("mesh repair close holes", Cmd::CloseHoles, "Mesh › Repair › Close holes"),
            ("tools measure", Cmd::Measure, "Tools › Measure…"),
            ("measure distance", Cmd::Measure, "Tools › Measure…"),
            (
                "tools sculpt versions sculpt patches",
                Cmd::SculptPatches,
                "Tools › Sculpt versions › Sculpt patches (Beta)…",
            ),
        ] {
            let result = ranked(all.clone(), query).remove(0);
            assert_eq!(result.cmd, Some(id));
            assert_eq!(result.menu_path.as_deref(), Some(path));
        }

        let patches = ranked(all, "sculpt patches").remove(0);
        assert_eq!(patches.cmd, Some(Cmd::SculptPatches));
        assert!(run(&mut ed, patches.act).is_none());
        assert!(ed.patches.open);
        assert!(entries(&ed, PaletteMode::Brushes).iter().all(|entry| entry.menu_path.is_none()));
    }

    #[test]
    fn radial_symmetry_is_searchable() {
        let mut ed = Editor::default();
        let result = ranked(entries(&ed, PaletteMode::Everything), "radial symmetry").remove(0);
        assert_eq!(result.cmd, Some(Cmd::RadialSymmetry));
        assert!(run(&mut ed, result.act).is_none());
        assert!(ed.show_symmetry);
    }

    #[test]
    fn running_entries_changes_the_editor() {
        let mut ed = Editor::default();
        assert!(run(&mut ed, Act::Brush(BrushKind::Inflate)).is_none());
        assert_eq!(ed.brush_kind, BrushKind::Inflate);
        let x = ed.symmetry().x;
        let toggle = ranked(entries(&ed, PaletteMode::Everything), "toggle x symmetry")[0].act.clone();
        run(&mut ed, toggle);
        assert_eq!(ed.symmetry().x, !x);
        assert_eq!(run(&mut ed, Act::Ui(UiAction::Save)), Some(UiAction::Save));
        assert!(!ed.surface_cursor);
        let align = ranked(entries(&ed, PaletteMode::Everything), "align cursor")[0].act.clone();
        assert_eq!(
            ranked(entries(&ed, PaletteMode::Everything), "align cursor")[0].label,
            "Align cursor to surface on / off"
        );
        run(&mut ed, align);
        assert!(ed.surface_cursor);
        assert!(ed.status.contains("surface"));
        run(&mut ed, Act::Guide(2));
        assert!(ed.guide.open);
        assert_eq!(ed.guide.topic, 2);
        ed.view.background = [0.2, 0.3, 0.4];
        let flat = ranked(entries(&ed, PaletteMode::Everything), "background flat")[0].act.clone();
        run(&mut ed, flat);
        assert_eq!(ed.view.background_style, BackgroundStyle::Flat);
        // The flat color is kept; only the style changes.
        assert_eq!(ed.view.background, [0.2, 0.3, 0.4]);
        let reset_bg = ranked(entries(&ed, PaletteMode::Everything), "reset viewport background")[0].act.clone();
        run(&mut ed, reset_bg);
        assert_eq!(ed.view.background_style, BackgroundStyle::Gradient);
        assert_eq!(ed.view.background, oxy_render::ViewSettings::default().background);
        let lens = ranked(entries(&ed, PaletteMode::Everything), "focal length 50 mm")[0].act.clone();
        run(&mut ed, lens);
        assert!((ed.focal_mm() - 50.0).abs() < 1e-4);
        let reset_lens = ranked(entries(&ed, PaletteMode::Everything), "reset focal")[0].act.clone();
        run(&mut ed, reset_lens);
        assert!((ed.focal_mm() - oxy_render::default_focal_mm()).abs() < 1e-4);
        assert!((ed.camera.fov_y - oxy_render::DEFAULT_FOV_Y).abs() < 1e-5);
        let open = ranked(entries(&ed, PaletteMode::Everything), "focal length")[0].act.clone();
        run(&mut ed, open);
        assert!(ed.show_focal_length);
    }

    /// A new command or brush in the palette with an empty explanation fails here.
    #[test]
    fn every_registered_command_and_brush_has_a_tooltip() {
        let ed = Editor::default();
        let all = entries(&ed, PaletteMode::Everything);
        assert!(all.len() > BrushKind::ALL.len());
        for e in &all {
            assert!(e.tooltip.trim().len() > 8, "missing tooltip for {}", e.label);
            match &e.act {
                Act::Brush(k) => {
                    assert!(e.tooltip.contains(k.label()), "{}", e.label);
                    assert!(e.tooltip.contains(widgets::brush_description(*k)), "{}", e.label);
                    if e.detail.is_empty() {
                        assert!(!e.tooltip.contains("Shortcut:"), "{}", e.label);
                    } else {
                        assert!(e.tooltip.contains(&format!("Shortcut: {}", e.detail)), "{}", e.label);
                    }
                }
                Act::Run(_) | Act::Ui(_) => {
                    if e.detail.is_empty() {
                        assert!(!e.tooltip.contains("Shortcut:"), "{}", e.label);
                    } else {
                        assert!(
                            e.tooltip.contains(&format!("Shortcut: {}", e.detail)),
                            "{} tooltip {:?} does not use binding {}",
                            e.label,
                            e.tooltip,
                            e.detail
                        );
                    }
                }
                Act::Preset(_) | Act::Recent(_) | Act::Guide(_) | Act::Plugin(..) => {}
            }
        }
        let brushes = entries(&ed, PaletteMode::Brushes);
        assert!(brushes.len() >= BrushKind::ALL.len());
        assert!(brushes.iter().all(|e| !e.tooltip.is_empty()));
    }
}
