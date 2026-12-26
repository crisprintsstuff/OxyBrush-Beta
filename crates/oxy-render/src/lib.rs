//! Matcap viewport renderer.
//!
//! Editable duplicates share their viewport geometry until they diverge.
//! Each piece keeps its own uniforms. Dirty chunks upload contiguous vertex
//! ranges, and index and face-color buffers are rebuilt when topology, face
//! groups or visibility change.

mod camera;
mod glass;
use oxy_mesh::hard_edges;
pub mod lighting;
mod modeling;
mod reference;
mod residency;
mod sdf_preview;
pub use residency::MeshView;
use residency::{PageCache, PageUploadBudget, ResidentSync};
mod splats;
mod vertex_pages;
#[cfg(test)]
mod vertex_pages_tests;
pub use reference::ReferencePlane;
pub use sdf_preview::SdfPreview;
pub use splats::SplatView;
use vertex_pages::{PageLayout, PageVertices, VertexPage};
pub mod matcap;
pub mod path_trace;

pub use camera::{
    Camera, DEFAULT_FOV_Y, FOCAL_MM_MAX, FOCAL_MM_MIN, FOCAL_PRESETS_MM, clamp_focal_mm, default_focal_mm,
    fov_y_from_focal_mm, quantize_focal_mm, wrap_signed_pi,
};
pub use glass::GlassMaterial;
pub use hard_edges::DEFAULT_SPLIT_ANGLE_DEG;
pub use matcap::MatcapPreset;
pub use modeling::{ModelingEdge, ModelingEdgeStyle};

use bytemuck::{Pod, Zeroable};
use oxy_mesh::Mesh;
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub mod diagnostics;
use wgpu::util::DeviceExt;

pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// View normal (xyz) and linear depth (w) for the screen-space shading passes.
const NORMAL_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
/// Matcaps a scene can show besides its own (layer 0): one per distinct
/// material given to a piece (see [`DrawItem::material`]).
pub const MATERIAL_SLOTS: u32 = 8;

/// Matcap texture size; custom matcaps are resampled to this.
pub const MATCAP_SIZE: u32 = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVertex {
    position: [f32; 3],
    normal: [f32; 3],
    mask: f32,
    group_color: u32,
    /// Vertex color, RGBA8 (alpha unused); white leaves the material as is.
    paint: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct UvVertex {
    vertex: GpuVertex,
    uv: [f32; 2],
    island: u32,
}

struct UvPreview {
    pipeline: wgpu::RenderPipeline,
    pipeline_culled: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    mesh: Option<(u64, UvMesh)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UvLabels {
    None,
    Islands,
    Draft(u64),
    Regions(u64),
}

struct UvMesh {
    vertices: wgpu::Buffer,
    geometry: (u64, u64, u64, u64, u32, UvLabels),
    params: wgpu::Buffer,
    display: [u32; 4],
    group: wgpu::BindGroup,
    images: [UvImage; 2],
}

struct UvImage {
    image: wgpu::Texture,
    size: [u32; 2],
    source: Option<BaseColorSource>,
}

/// The committed image is shared with the document. A changing stroke is
/// identified by its editor revision and borrows its working pixels.
#[derive(Clone, Copy)]
pub enum BaseColorPreview<'a> {
    Stored { texture: &'a oxy_mesh::render_material::RenderTexture, baked_vertex_color: bool },
    Stroke { size: [u32; 2], rgb: &'a [u8], revision: u64, baked_vertex_color: bool },
}

#[derive(Clone, Copy, Default)]
pub struct TexturePreviews<'a> {
    pub base_color: Option<BaseColorPreview<'a>>,
    pub material: Option<BaseColorPreview<'a>>,
}

/// Face labels before unwrapping. Change revision whenever the IDs change.
#[derive(Clone, Copy)]
pub struct SeamRegionPreview<'a> {
    pub ids: &'a [u32],
    pub selected: Option<u32>,
    pub revision: u64,
}

impl SeamRegionPreview<'_> {
    /// Encode a checked region for the viewport. The selected region keeps
    /// its original ID. Two high bits are free under the Paint face limit.
    pub const fn checked_label(id: u32, needs_seams: bool) -> u32 {
        id | if needs_seams { 0x8000_0000 } else { 0x4000_0000 }
    }
}

/// Transient checker and linked selection for one UV-mapped piece.
#[derive(Clone, Copy)]
pub struct UvInspection<'a> {
    /// One ID per triangle. Zero marks faces without a usable UV chart.
    pub islands: &'a [u32],
    pub checker: bool,
    pub selected: Option<u32>,
    /// A draft layout displayed in place of the piece's committed coordinates.
    pub draft: Option<UvDraft<'a>>,
}

impl UvInspection<'_> {
    /// Reserved label outside the Paint triangle budget. Select this ID
    /// for a light fill over the committed UVs. The draft revision tracks
    /// changes to the labels alone, so painted textures remain visible.
    pub const COMPLETE_FACE: u32 = 0x8000_0000;

    /// Per-triangle UV checks over the saved texture or checker. In this
    /// mode labels are 0 for unmapped, 1 for clear, or a packed sRGB tint.
    /// Use a fresh draft revision when replacing the labels.
    pub const CHECKS: u32 = 0x8000_0001;

    pub const fn check_tint([r, g, b]: [u8; 3]) -> u32 {
        u32::from_le_bytes([r, g, b, 255])
    }
}

#[derive(Clone, Copy)]
pub struct UvDraft<'a> {
    pub corners: &'a [[glam::Vec2; 3]],
    pub revision: u64,
}

enum BaseColorSource {
    Stored(std::sync::Arc<[u8]>),
    Stroke(u64),
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    view: [[f32; 4]; 4],
    /// x: flat shading (1) or smooth (0), y: mask overlay strength,
    /// z: viewport aspect (w / h), w: flat background (1) or gradient (0).
    params: [f32; 4],
    mask_color: [f32; 4],
    /// Background gradient: color at the center and at the edges (linear).
    bg_center: [f32; 4],
    bg_edge: [f32; 4],
    wireframe_color: [f32; 4],
    /// Floor grid: height, cell size, fade radius, opacity (0 hides it).
    floor: [f32; 4],
    /// Floor grid: center x, center z; z: show vertex color (1) or not
    /// (kept here, in a spare slot, so the block's layout stays fixed).
    /// w: viewport height in pixels for the UV point overlay.
    floor_center: [f32; 4],
    /// Viewport lights (all zero: the matcap).
    lighting: lighting::GpuLighting,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostUniforms {
    /// 1/P[0][0], 1/P[1][1], orthographic flag, unused
    proj: [f32; 4],
    /// Viewport rectangle in framebuffer pixels.
    viewport: [f32; 4],
    /// Obscurance strength, cavity strength, obscurance radius (world), camera distance.
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PieceUniforms {
    flags: [f32; 4],
    /// x: matcap layer (0 the scene's), y: inactive look (see
    /// [`InactiveLook::code`]), z: its strength, w: show diagnostic color map.
    material: [f32; 4],
    /// The Tint look's color (linear), w unused.
    inactive_color: [f32; 4],
    /// Linear glass tint and index of refraction.
    glass_tint: [f32; 4],
    /// Roughness, encoded frost seed, absorption, and exit refraction.
    glass_surface: [f32; 4],
    /// Linear strand colors. Root w is zero when disabled, or one plus the gradient center.
    /// Tip w is the gradient spread.
    fur_root: [f32; 4],
    fur_tip: [f32; 4],
    matcap_color: [f32; 4],
}

/// How pieces other than the active one are shown when there are several
/// (View > Inactive pieces), so the active one stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InactiveLook {
    /// Desaturated and a little darker (OxyBrush's look so far).
    #[default]
    GreyOut,
    /// Darker, keeping their colors and materials.
    Darken,
    /// Washed with a color of your choice.
    Tint,
    /// As they are: true materials and colors.
    Off,
}

impl InactiveLook {
    pub const ALL: [InactiveLook; 4] =
        [InactiveLook::GreyOut, InactiveLook::Darken, InactiveLook::Tint, InactiveLook::Off];

    pub fn label(self) -> &'static str {
        match self {
            InactiveLook::GreyOut => "Grey out",
            InactiveLook::Darken => "Darken",
            InactiveLook::Tint => "Tint",
            InactiveLook::Off => "Off (true materials)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            InactiveLook::GreyOut => "grey",
            InactiveLook::Darken => "darken",
            InactiveLook::Tint => "tint",
            InactiveLook::Off => "off",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key() == key)
    }

    /// The shader's code for it (`Piece.material.y`).
    fn code(self) -> f32 {
        match self {
            InactiveLook::Off => 0.0,
            InactiveLook::GreyOut => 1.0,
            InactiveLook::Darken => 2.0,
            InactiveLook::Tint => 3.0,
        }
    }
}

/// Viewport backdrop: a soft radial gradient, or one flat color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundStyle {
    /// Soft radial gradient from `background_center` to `background`.
    #[default]
    Gradient,
    /// A single color, `background`. The center color is kept so switching
    /// back to a gradient restores it.
    Flat,
}

impl BackgroundStyle {
    pub const ALL: [Self; 2] = [Self::Gradient, Self::Flat];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gradient => "Gradient",
            Self::Flat => "Flat",
        }
    }

    /// Key in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Gradient => "gradient",
            Self::Flat => "flat",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == k)
    }
}

/// Per-frame display options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewSettings {
    pub show_mask: bool,
    pub show_groups: bool,
    /// Tint the surface with vertex color (painted or imported). Off shows
    /// the plain material; the colors are kept.
    pub show_vertex_color: bool,
    /// How inactive pieces are shown, how strongly (0..=1), and the Tint
    /// color (sRGB, 0..=1).
    pub inactive_look: InactiveLook,
    pub inactive_strength: f32,
    pub inactive_color: [f32; 3],
    pub xray: bool,
    pub xray_scope: XrayScope,
    pub xray_opacity: f32,
    /// How the viewport backdrop is drawn.
    pub background_style: BackgroundStyle,
    /// Background color at the viewport edges, or the only color when
    /// `background_style` is flat (linear RGB).
    pub background: [f64; 3],
    /// Background color at the center of a gradient (linear RGB). A soft
    /// radial falloff to `background` keeps the model readable. Ignored
    /// while the style is flat, and kept so the gradient can come back.
    pub background_center: [f64; 3],
    /// Ambient occlusion strength, 0 (off) to 1: darkens areas that other
    /// parts of the surface shade, such as the inside of folds.
    pub ambient_occlusion: f32,
    /// Smooth high-contrast viewport edges in screen space.
    pub anti_aliasing: bool,
    /// Cavity strength, 0 (off) to 1: darkens creases and pores and
    /// brightens edges, so fine detail reads clearly.
    pub cavity: f32,
    /// Shade each triangle flat (faceted) instead of smoothing normals
    /// across the surface.
    pub flat_shading: bool,
    /// Cull back faces when drawing non-instanced viewport mesh surfaces.
    pub backface_culling: bool,
    /// Hard edges: faces meeting at more than this angle (degrees) get
    /// their own normals at the shared corner. 180 keeps every edge smooth.
    /// A viewport setting that does not alter the stored mesh normals.
    pub hard_edge_angle: f32,
    /// Overlay polygon edges atop the shaded surface.
    pub wireframe: bool,
    /// Opacity of the wireframe lines (0.0 to 1.0).
    pub wireframe_opacity: f32,
    /// Wireframe line color (linear RGB). Defaults to neutral dark slate.
    pub wireframe_color: [f64; 3],
    /// Floor grid under the model, or `None` for no grid. Fit it to the
    /// scene each frame with [`FloorGrid::fit`].
    pub floor: Option<FloorGrid>,
    /// Viewport lights instead of the matcap, when `lighting.enabled`.
    pub lighting: lighting::Lighting,
    /// Bounds of the visible pieces (min, max), which light positions are
    /// relative to. Set each frame with the scene.
    pub scene_bounds: Option<([f32; 3], [f32; 3])>,
}

/// A grid on the floor under the model: a horizontal plane at `height`,
/// centered under the model, with lines every `cell` and a bolder line every
/// ten cells, fading out towards `radius`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloorGrid {
    pub height: f32,
    pub center: [f32; 2],
    pub cell: f32,
    pub radius: f32,
    /// Shader plane code: XZ (1), XY (2), or ZY (3).
    plane: f32,
}

impl FloorGrid {
    /// A grid that sits just under the bottom of `min..max` (the visible
    /// scene's bounds), with a cell size that follows the model's size, so
    /// the grid moves and rescales with the model.
    pub fn fit(min: [f32; 3], max: [f32; 3]) -> Option<FloorGrid> {
        if !(min.iter().chain(&max).all(|v| v.is_finite())) || (0..3).any(|i| max[i] < min[i]) {
            return None;
        }
        let size = (0..3).map(|i| max[i] - min[i]).fold(0.0f32, f32::max).max(1e-3);
        // A "nice" step (1, 2 or 5 times a power of ten) giving about 10–20
        // cells across the model.
        let raw = size / 12.0;
        let pow = 10f32.powf(raw.log10().floor());
        let cell = [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * pow).find(|c| *c >= raw * 0.75).unwrap_or(10.0 * pow);
        // Snap the center to the bold lines, so lines don't slide while sculpting.
        let major = cell * 10.0;
        let snap = |v: f32| (v / major).round() * major;
        let center = [snap((min[0] + max[0]) * 0.5), snap((min[2] + max[2]) * 0.5)];
        Some(FloorGrid {
            height: min[1] - size * 0.002,
            center,
            cell,
            radius: (size * 2.5).max(cell * 12.0),
            plane: 1.0,
        })
    }
    /// For snapped orthographic views, face the grid toward the camera and
    /// place it beyond the far side of the visible model.
    pub fn orthographic(min: [f32; 3], max: [f32; 3], forward: glam::Vec3) -> Option<Self> {
        let (axes, depth, plane) = if forward.z.abs() > 0.999 {
            ([0, 2, 1], forward.z, 2.0)
        } else if forward.x.abs() > 0.999 {
            ([2, 0, 1], forward.x, 3.0)
        } else if forward.y.abs() > 0.999 {
            ([0, 1, 2], forward.y, 1.0)
        } else {
            return Self::fit(min, max);
        };
        let mut grid = Self::fit(axes.map(|i| min[i]), axes.map(|i| max[i]))?;
        if depth > 0.0 {
            grid.height = max[axes[1]] + (min[axes[1]] - grid.height);
        }
        grid.plane = plane;
        Some(grid)
    }
}

impl ViewSettings {
    /// Put the backdrop back to the built-in gradient and its colors.
    pub fn reset_background(&mut self) {
        let d = Self::default();
        self.background_style = d.background_style;
        self.background = d.background;
        self.background_center = d.background_center;
    }
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            show_mask: true,
            show_groups: false,
            show_vertex_color: true,
            inactive_look: InactiveLook::GreyOut,
            inactive_strength: 1.0,
            inactive_color: [0.25, 0.35, 0.6],
            xray: false,
            xray_scope: XrayScope::default(),
            xray_opacity: 0.35,
            background_style: BackgroundStyle::Gradient,
            // Neutral linear gray. The previous defaults raised blue
            // (0.010, 0.011, 0.013 and 0.062, 0.064, 0.070); after the sRGB
            // framebuffer encodes them that is a cool cast across the
            // viewport. These keep the old luminance (the green channel).
            // Gradient and flat both start from these; flat draws `background` only.
            background: [0.011, 0.011, 0.011],
            background_center: [0.064, 0.064, 0.064],
            ambient_occlusion: 0.7,
            anti_aliasing: false,
            cavity: 0.6,
            flat_shading: false,
            backface_culling: false,
            hard_edge_angle: DEFAULT_SPLIT_ANGLE_DEG,
            wireframe: false,
            wireframe_opacity: 0.7,
            wireframe_color: [0.10, 0.12, 0.16],
            floor: None,
            lighting: lighting::Lighting::default(),
            scene_bounds: None,
        }
    }
}

/// Where to draw: a color view, its size, and the viewport rectangle in
/// physical pixels (x, y, width, height).
#[derive(Clone, Copy)]
pub struct RenderTarget<'a> {
    pub view: &'a wgpu::TextureView,
    pub size: (u32, u32),
    pub viewport: [f32; 4],
    /// Clear the output color target. Later split panes load it to preserve
    /// earlier panes. Offscreen targets are cleared per pass.
    pub clear: bool,
}

/// Which meshes are composited translucently when viewport X-ray is enabled.
///
/// The factory default is inactive pieces (ghost everything but the piece
/// you are editing), matching the usual default in other sculpt apps (#521).
/// The user's last choice is remembered in settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XrayScope {
    AllVisible,
    Active,
    #[default]
    Inactive,
}

impl XrayScope {
    pub const ALL: [Self; 3] = [Self::AllVisible, Self::Active, Self::Inactive];

    pub fn label(self) -> &'static str {
        match self {
            Self::AllVisible => "All visible pieces",
            Self::Active => "Active piece",
            Self::Inactive => "Inactive pieces",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::AllVisible => "all",
            Self::Active => "active",
            Self::Inactive => "inactive",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    fn includes(self, item: &DrawItem) -> bool {
        !item.kind.is_preview()
            && match self {
                Self::AllVisible => true,
                Self::Active => item.active,
                Self::Inactive => !item.active,
            }
    }
}

/// Scene surfaces and temporary viewport geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawKind {
    Piece,
    TintedPreview,
    MaterialPreview,
    /// The active Boolean source drawn translucently over the result.
    OperandPreview,
}

impl DrawKind {
    fn is_preview(self) -> bool {
        self != Self::Piece
    }
}

/// One piece or temporary preview to draw this frame.
#[derive(Debug, Clone, Copy)]
pub struct DrawItem {
    pub id: u64,
    pub active: bool,
    pub kind: DrawKind,
    /// Which matcap the piece is shown with: 0 the scene's, 1 to
    /// [`MATERIAL_SLOTS`] one set with [`Viewport::set_material_slot`].
    pub material: u32,
    /// Draw the piece's mesh once per transform of this instance set (see
    /// [`ViewportRenderer::set_instances`]) instead of once in place.
    pub instances: Option<u64>,
    /// Draw this piece's edges even with the wireframe off (Poly Edit shows
    /// the edited piece's polygons this way, hidden where the surface is
    /// in front of them).
    pub wireframe: bool,
    /// Display vertex colors as a diagnostic map on this item, independent
    /// of the viewport's paint, face-group and mask visibility settings.
    pub color_map: bool,
    /// For an instanced strand mesh with local y from root (0) to tip (1).
    pub fur_colors: Option<oxy_mesh::fur::Colors>,
    pub glass: Option<GlassMaterial>,
}

impl DrawItem {
    fn shading_code(&self, multiple: bool) -> f32 {
        match self.kind {
            DrawKind::TintedPreview | DrawKind::OperandPreview => 2.0,
            DrawKind::Piece if multiple && !self.active => 0.0,
            DrawKind::MaterialPreview | DrawKind::Piece => 1.0,
        }
    }
}

/// Opacity of a piece's edges shown with [`DrawItem::wireframe`] while the
/// wireframe is off.
pub const ITEM_WIREFRAME_OPACITY: f32 = 0.9;

/// Maximum number of triangles for which a wireframe index buffer is generated.
///
/// On meshes denser than 10 million triangles, individual edges are sub-pixel,
/// generating over 60 million line indices (exceeding standard GPU buffer limits
/// and driver memory thresholds). Skipping wireframe on extreme meshes prevents
/// 32-bit integer overflows and driver allocation crashes.
pub const MAX_WIREFRAME_TRIANGLES: usize = 10_000_000;

/// Maximum number of triangles in a single GPU draw call partition.
///
/// Splitting draw calls and index buffers into bounded chunks (1,048,576 triangles,
/// 12 MB index buffer, 4 MB face colors slice) ensures that neither index buffers nor
/// storage buffer bindings ever exceed hardware limits (such as the standard 128 MB
/// max_storage_buffer_binding_size limit) and prevents VRAM allocation fragmentation.
pub const PARTITION_TRIANGLES: usize = 1_048_576;

/// Per-instance data: a model matrix (source space to world), as four
/// columns (vertex slot 1, shader locations 5 to 8).
const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4];

fn instance_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: 64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &INSTANCE_ATTRIBUTES,
    }
}

/// One set of instance transforms on the GPU.
struct InstanceSet {
    buffer: wgpu::Buffer,
    capacity: u32,
    count: u32,
    draw_limit: u32,
}

impl InstanceSet {
    fn draw_count(&self) -> u32 {
        self.count.min(self.draw_limit)
    }
}

/// One bounded draw call partition of an index buffer and its face colors bind group.
struct GpuPartition {
    page: usize,
    draw: bool,
    indices: wgpu::Buffer,
    index_count: u32,
    index_format: wgpu::IndexFormat,
    face_colors: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

#[derive(Clone)]
struct PartitionPlan {
    triangle_limit: usize,
    per_face_colors: bool,
    any_hidden: bool,
    uniform_color: Option<wgpu::Buffer>,
}

impl PartitionPlan {
    fn ranges(&self, count: usize) -> impl Iterator<Item = std::ops::Range<usize>> {
        let limit = self.triangle_limit;
        (0..count).step_by(limit).map(move |start| start..(start + limit).min(count))
    }
}

struct PartitionMesh<'a> {
    mesh: &'a Mesh,
    hard: &'a hard_edges::HardEdges,
    lut: &'a [u32],
    uniforms: &'a wgpu::Buffer,
}

struct GpuMesh {
    vertices: Vec<VertexPage>,
    partitions: Vec<GpuPartition>,
    line_indices: Vec<Option<(wgpu::Buffer, u32)>>,
    copy_fans: Option<Arc<[u32]>>,
    residency: Option<PageCache>,
    piece_uniforms: wgpu::Buffer,
    uploaded_piece_uniforms: Option<PieceUniforms>,
    topology_version: u64,
    face_version: u64,
    viewport_share: Option<u64>,
    group_lut: Vec<u32>,
    /// Vertices drawn with one normal per smooth fan (hard edges).
    hard: Arc<hard_edges::HardEdges>,
    /// The hard-edge angle this mesh was built with. A different angle
    /// rebuilds it; the same angle does not.
    split_angle: f32,
    wireframe: bool,
}

impl GpuMesh {
    fn draw_partitions(&self, pass: &mut wgpu::RenderPass<'_>, count: u32, bind_piece: bool) {
        let mut bound_page = None;
        for part in self.partitions.iter().filter(|part| part.draw) {
            if bound_page != Some(part.page) {
                pass.set_vertex_buffer(0, self.vertices[part.page].buffer.slice(..));
                bound_page = Some(part.page);
            }
            if bind_piece {
                pass.set_bind_group(1, &part.bind_group, &[]);
            }
            pass.set_index_buffer(part.indices.slice(..), part.index_format);
            pass.draw_indexed(0..part.index_count, 0, 0..count);
        }
    }
}

/// Unique live mesh buffers requested from wgpu by the viewport.
pub struct MeshBufferProfile {
    pub meshes: usize,
    pub bytes: u64,
    pub largest: u64,
    pub resident_pages: usize,
    pub tracked_pages: usize,
}

pub struct ViewportRenderer {
    page_upload_wait_ns: Option<AtomicU64>,
    pipeline: wgpu::RenderPipeline,
    pipeline_culled: wgpu::RenderPipeline,
    wireframe_pipeline: wgpu::RenderPipeline,
    modeling: modeling::ModelingPass,
    sdf_preview: Option<sdf_preview::SdfPass>,
    scene_matcap_color: [f32; 4],
    piece_matcap_colors: HashMap<u64, [f32; 4]>,
    /// The same three for instanced items (surface instances), so ordinary
    /// pieces keep their vertex shader exactly as it was.
    pipeline_instanced: wgpu::RenderPipeline,
    glass_pipeline: wgpu::RenderPipeline,
    glass_pipeline_instanced: wgpu::RenderPipeline,
    glass_back_pipeline: wgpu::RenderPipeline,
    glass_exit_pipeline: wgpu::RenderPipeline,
    wireframe_pipeline_instanced: wgpu::RenderPipeline,
    shadow_pipeline_instanced: wgpu::RenderPipeline,
    background_pipeline: wgpu::RenderPipeline,
    floor_pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    piece_layout: wgpu::BindGroupLayout,
    matcap: wgpu::Texture,
    meshes: HashMap<u64, GpuMesh>,
    uv_preview: UvPreview,
    /// Instance sets by key (surface instances, RFC 0022).
    instance_sets: HashMap<u64, InstanceSet>,
    depth: Option<(wgpu::TextureView, u32, u32)>,
    exact_face_colors: bool,
    default_face_colors: wgpu::Buffer,
    color_format: wgpu::TextureFormat,
    post_uniforms: wgpu::Buffer,
    post_layout: wgpu::BindGroupLayout,
    ao_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    antialias_pipeline: wgpu::RenderPipeline,
    references: reference::ReferencePass,
    splats: splats::SplatPass,
    xray_pipeline: wgpu::RenderPipeline,
    /// 1x1 stand-in bound as the obscurance input while the obscurance pass
    /// itself renders (a texture can't be read and written in one pass).
    dummy_ao: wgpu::TextureView,
    targets: Option<ShadingTargets>,
    /// Shadow maps: a depth texture array (a 1x1 stand-in until a light
    /// casts shadows), its per-layer views, and the bind group that reads it.
    viewport_layout: wgpu::BindGroupLayout,
    matcap_view: wgpu::TextureView,
    matcap_sampler: wgpu::Sampler,
    shadow_sampler: wgpu::Sampler,
    shadow_maps: ShadowMaps,
    shadow_pipeline: wgpu::RenderPipeline,
    shadow_matrices: wgpu::Buffer,
    shadow_group: wgpu::BindGroup,
}

/// Shadow-map texture array and its views.
struct ShadowMaps {
    size: u32,
    layers: Vec<wgpu::TextureView>,
    array: wgpu::TextureView,
}

/// Bytes between per-layer matrices in the shadow uniform buffer (the
/// minimum dynamic-offset alignment wgpu guarantees).
const SHADOW_STRIDE: u64 = 256;

fn shadow_maps(device: &wgpu::Device, size: u32, layers: u32) -> ShadowMaps {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("oxy shadow maps"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let array = tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let layers = (0..layers)
        .map(|i| {
            tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    ShadowMaps { size, layers, array }
}

/// Offscreen targets for the shading passes, sized to the window.
struct ShadingTargets {
    size: (u32, u32),
    color: wgpu::TextureView,
    normal_depth: wgpu::TextureView,
    ao: wgpu::TextureView,
    ao_group: wgpu::BindGroup,
    composite_group: wgpu::BindGroup,
    glass_back: Option<GlassBackTargets>,
    antialias: Option<AntialiasTarget>,
}

struct AntialiasTarget {
    color: wgpu::TextureView,
    group: wgpu::BindGroup,
}

struct GlassBackTargets {
    surfaces: wgpu::TextureView,
    has_normals: bool,
    depth_test: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// Features the renderer can use if the adapter offers them.
pub fn optional_features() -> wgpu::Features {
    wgpu::Features::PRIMITIVE_INDEX
}

/// Stable, well-spread color for a face group (packed RGBA8, little-endian).
pub fn group_color(group: u32) -> u32 {
    // Golden-ratio hue steps give distinct neighbors; medium saturation keeps
    // the matcap shading readable.
    let h = (group as f32 * 0.618_034 + 0.11).fract();
    let s = 0.55;
    let v = 0.95;
    let k = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    let (r, g, b) = (k(5.0), k(3.0), k(1.0));
    (r * 255.0) as u32 | ((g * 255.0) as u32) << 8 | ((b * 255.0) as u32) << 16 | 0xff << 24
}

impl ViewportRenderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, color_format: wgpu::TextureFormat) -> Self {
        let exact_face_colors = device.features().contains(wgpu::Features::PRIMITIVE_INDEX);
        let src = include_str!("shader.wgsl");
        let src = if exact_face_colors { src.replace("//PRIM ", "") } else { src.to_string() };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxy viewport"),
            source: wgpu::ShaderSource::Wgsl(src.into()),
        });

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oxy uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let matcap = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oxy matcap"),
            // Layer 0: the scene's matcap; then one per piece material slot.
            size: wgpu::Extent3d { width: MATCAP_SIZE, height: MATCAP_SIZE, depth_or_array_layers: 1 + MATERIAL_SLOTS },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("oxy matcap sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxy viewport layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let piece_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxy piece layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let matcap_view = matcap.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("oxy shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_maps = shadow_maps(device, 1, lighting::MAX_LIGHTS as u32);
        let bind_group = viewport_bind_group(
            device,
            &layout,
            &uniforms,
            &matcap_view,
            &sampler,
            &shadow_maps.array,
            &shadow_sampler,
        );

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxy viewport pipeline layout"),
            bind_group_layouts: &[Some(&layout), Some(&piece_layout)],
            immediate_size: 0,
        });
        // Background: a fullscreen triangle drawn first, behind everything.
        let background_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxy background pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let background_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oxy background pipeline"),
            layout: Some(&background_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_background"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_background"),
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: NORMAL_DEPTH_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });
        let attributes =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32, 3 => Uint32, 4 => Uint32];
        let buffers_pipeline = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GpuVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            }),
            Some(instance_layout()),
        ];
        let mesh_targets = [
            Some(wgpu::ColorTargetState { format: color_format, blend: None, write_mask: wgpu::ColorWrites::ALL }),
            Some(wgpu::ColorTargetState {
                format: NORMAL_DEPTH_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            }),
        ];
        let glass_back_targets = [Some(wgpu::ColorTargetState {
            format: wgpu::TextureFormat::R32Float,
            blend: None,
            write_mask: wgpu::ColorWrites::RED,
        })];
        let uv_attributes = [
            attributes[0],
            attributes[1],
            attributes[2],
            attributes[3],
            attributes[4],
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: std::mem::offset_of!(UvVertex, uv) as u64,
                shader_location: 9,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: std::mem::offset_of!(UvVertex, island) as u64,
                shader_location: 10,
            },
        ];
        let uv_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<UvVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &uv_attributes,
        })];
        let make_pipeline = |entry: &str, fragment, instanced, layout: &wgpu::PipelineLayout, cull_mode| {
            let targets = match fragment {
                "fs_glass" => &mesh_targets[..1],
                "fs_glass_back" => &glass_back_targets[..],
                "fs_glass_exit" => &mesh_targets[1..],
                _ => &mesh_targets[..],
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("oxy viewport pipeline"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: if entry == "vs_uv" {
                        &uv_buffers
                    } else if instanced {
                        &buffers_pipeline[..]
                    } else {
                        &buffers_pipeline[..1]
                    },
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make_pipeline("vs_main", "fs_main", false, &pipeline_layout, None);
        let pipeline_culled = make_pipeline("vs_main", "fs_main", false, &pipeline_layout, Some(wgpu::Face::Back));
        let pipeline_instanced = make_pipeline("vs_main_instanced", "fs_main", true, &pipeline_layout, None);
        let uv_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxy base color preview"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let uv_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxy base color preview pipeline layout"),
            bind_group_layouts: &[Some(&layout), Some(&piece_layout), Some(&uv_layout)],
            immediate_size: 0,
        });
        let uv_preview = UvPreview {
            pipeline: make_pipeline("vs_uv", "fs_uv", false, &uv_pipeline_layout, None),
            pipeline_culled: make_pipeline("vs_uv", "fs_uv", false, &uv_pipeline_layout, Some(wgpu::Face::Back)),
            layout: uv_layout,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("oxy base color sampler"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            mesh: None,
        };

        // Floor grid: a quad drawn after the pieces, blended over the color
        // target and depth-tested (not written), so the model hides it. It
        // leaves the normal/depth target alone, so the screen-space shading
        // treats the floor as background.
        let floor_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oxy floor grid pipeline"),
            layout: Some(&background_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_floor"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_floor"),
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: NORMAL_DEPTH_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::empty(),
                    }),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });

        // Screen-space shading passes (obscurance, then blur + cavity + composite).
        let wireframe_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxy wireframe shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("wireframe.wgsl").into()),
        });
        let buffers_wireframe_pipeline = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GpuVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            }),
            Some(instance_layout()),
        ];
        let make_wireframe_pipeline = |entry: &'static str, instanced: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("oxy wireframe pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &wireframe_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: if instanced { &buffers_wireframe_pipeline[..] } else { &buffers_wireframe_pipeline[..1] },
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::LineList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    bias: Default::default(),
                    stencil: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &wireframe_shader,
                    entry_point: Some("fs_wireframe"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(wgpu::ColorTargetState {
                            format: color_format,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
                        Some(wgpu::ColorTargetState {
                            format: NORMAL_DEPTH_FORMAT,
                            blend: None,
                            write_mask: wgpu::ColorWrites::empty(),
                        }),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let wireframe_pipeline = make_wireframe_pipeline("vs_wireframe", false);
        let wireframe_pipeline_instanced = make_wireframe_pipeline("vs_wireframe_instanced", true);

        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxy shading"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shading.wgsl").into()),
        });
        let post_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oxy post uniforms"),
            size: std::mem::size_of::<PostUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxy post layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1),
                texture_entry(2),
                texture_entry(3),
            ],
        });
        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxy post pipeline layout"),
            bind_group_layouts: &[Some(&post_layout)],
            immediate_size: 0,
        });
        let glass_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxy glass pipeline layout"),
            bind_group_layouts: &[Some(&layout), Some(&piece_layout), Some(&post_layout)],
            immediate_size: 0,
        });
        let glass_back_pipeline =
            make_pipeline("vs_glass_back", "fs_glass_back", false, &pipeline_layout, Some(wgpu::Face::Front));
        let glass_exit_pipeline =
            make_pipeline("vs_glass_exit", "fs_glass_exit", false, &pipeline_layout, Some(wgpu::Face::Front));
        let glass_pipeline = make_pipeline("vs_main", "fs_glass", false, &glass_layout, None);
        let glass_pipeline_instanced = make_pipeline("vs_main_instanced", "fs_glass", true, &glass_layout, None);
        let post_pipeline = |label, entry, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&post_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &post_shader,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &post_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let ao_pipeline = post_pipeline("oxy ambient occlusion", "fs_ao", AO_FORMAT, None);
        let composite_pipeline = post_pipeline("oxy composite", "fs_composite", color_format, None);
        let antialias_pipeline = post_pipeline("oxy viewport anti-aliasing", "fs_antialias", color_format, None);
        let xray_pipeline = post_pipeline(
            "oxy X-ray composite",
            "fs_xray",
            color_format,
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Constant,
                    dst_factor: wgpu::BlendFactor::OneMinusConstant,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
        );
        let dummy_ao = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("oxy dummy ao"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: AO_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());

        // Shadow maps: the scene drawn depth-only from each shadowing light.
        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxy shadow shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shadow.wgsl").into()),
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxy shadow layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let shadow_matrices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oxy shadow matrices"),
            size: SHADOW_STRIDE * lighting::MAX_LIGHTS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oxy shadow bind group"),
            layout: &shadow_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &shadow_matrices,
                    offset: 0,
                    size: wgpu::BufferSize::new(64),
                }),
            }],
        });
        let shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxy shadow pipeline layout"),
            bind_group_layouts: &[Some(&shadow_layout)],
            immediate_size: 0,
        });
        let buffers_shadow_pipeline = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GpuVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3],
            }),
            Some(instance_layout()),
        ];
        let make_shadow_pipeline = |entry: &'static str, instanced: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("oxy shadow pipeline"),
                layout: Some(&shadow_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shadow_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: if instanced { &buffers_shadow_pipeline[..] } else { &buffers_shadow_pipeline[..1] },
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    // Slope-scaled bias keeps grazing surfaces from shadowing
                    // themselves (the shader also offsets along the normal).
                    bias: wgpu::DepthBiasState { constant: 2, slope_scale: 1.5, clamp: 0.0 },
                }),
                multisample: Default::default(),
                fragment: None,
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow_pipeline = make_shadow_pipeline("vs_shadow", false);
        let shadow_pipeline_instanced = make_shadow_pipeline("vs_shadow_instanced", true);

        let default_face_colors = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("oxy default face color"),
            contents: bytemuck::bytes_of(&group_color(0)),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let mut r = Self {
            page_upload_wait_ns: cfg!(feature = "stroke-profile").then(AtomicU64::default),
            splats: splats::SplatPass::new(device, &layout, color_format),
            viewport_layout: layout,
            matcap_view,
            matcap_sampler: sampler,
            shadow_sampler,
            shadow_maps,
            shadow_pipeline,
            shadow_matrices,
            shadow_group,
            pipeline,
            pipeline_culled,
            wireframe_pipeline,
            modeling: modeling::ModelingPass::new(device, &background_layout, &wireframe_shader, color_format),
            sdf_preview: None,
            scene_matcap_color: [1.0; 4],
            piece_matcap_colors: HashMap::new(),
            pipeline_instanced,
            glass_pipeline,
            glass_pipeline_instanced,
            glass_back_pipeline,
            glass_exit_pipeline,
            wireframe_pipeline_instanced,
            shadow_pipeline_instanced,
            background_pipeline,
            floor_pipeline,
            color_format,
            post_uniforms,
            post_layout,
            ao_pipeline,
            composite_pipeline,
            antialias_pipeline,
            xray_pipeline,
            references: reference::ReferencePass::new(device, color_format),
            dummy_ao,
            targets: None,
            uniforms,
            bind_group,
            piece_layout,
            matcap,
            meshes: HashMap::new(),
            uv_preview,
            instance_sets: HashMap::new(),
            depth: None,
            exact_face_colors,
            default_face_colors,
        };
        r.set_matcap(queue, MatcapPreset::Terracotta);
        r
    }

    /// Cache the edited piece's guide lines by draw ID and mesh revisions.
    pub fn sync_modeling_edges(
        &mut self,
        device: &wgpu::Device,
        key: Option<(u64, [u64; 4])>,
        edges: impl FnOnce() -> Vec<ModelingEdge>,
    ) {
        self.modeling.sync(device, key, edges);
    }

    /// Draw a draft in the opaque viewport pass alongside the polygon mesh.
    /// Clear it with `None` when leaving the draft.
    pub fn set_sdf_preview(&mut self, device: &wgpu::Device, preview: Option<SdfPreview<'_>>) {
        self.set_sdf_preview_with_mirrors(device, preview, oxy_mesh::sdf::OperandMirrors::default());
    }

    /// Update the analytic draft with per-operand world-origin mirror planes.
    pub fn set_sdf_preview_with_mirrors(
        &mut self,
        device: &wgpu::Device,
        preview: Option<SdfPreview<'_>>,
        mirrors: oxy_mesh::sdf::OperandMirrors,
    ) {
        self.set_sdf_preview_with_styles(device, preview, mirrors, &oxy_mesh::sdf::OperandStyles::default());
    }

    /// Update a draft with its per-operand colors and color-only operations.
    pub fn set_sdf_preview_with_styles(
        &mut self,
        device: &wgpu::Device,
        preview: Option<SdfPreview<'_>>,
        mirrors: oxy_mesh::sdf::OperandMirrors,
        styles: &oxy_mesh::sdf::OperandStyles,
    ) {
        self.set_sdf_preview_with_appearance(
            device,
            preview,
            mirrors,
            styles.appearance(oxy_mesh::sdf::ColorBlendMode::Legacy),
        );
    }

    /// Draw the recipe with its selected Boolean color policy.
    pub fn set_sdf_preview_with_appearance(
        &mut self,
        device: &wgpu::Device,
        preview: Option<SdfPreview<'_>>,
        mirrors: oxy_mesh::sdf::OperandMirrors,
        appearance: oxy_mesh::sdf::Appearance<'_>,
    ) {
        if preview.is_some() && self.sdf_preview.is_none() {
            self.sdf_preview = Some(sdf_preview::SdfPass::new(device, &self.viewport_layout, self.color_format));
        }
        if let Some(pass) = &mut self.sdf_preview {
            pass.set(preview, mirrors, appearance);
        }
    }

    /// Whether face-group colors are exact per triangle (vs. per vertex).
    pub fn exact_face_colors(&self) -> bool {
        self.exact_face_colors
    }

    pub fn set_matcap(&mut self, queue: &wgpu::Queue, preset: MatcapPreset) {
        self.set_matcap_pixels(queue, &matcap::generate(preset, MATCAP_SIZE));
    }

    /// Set the current frame's Matcap appearance in linear RGB and brightness.
    pub fn set_matcap_colors(&mut self, scene: [f32; 4], pieces: HashMap<u64, [f32; 4]>) {
        self.scene_matcap_color = scene;
        self.piece_matcap_colors = pieces;
    }

    /// Use an image as the matcap: `MATCAP_SIZE`² RGBA8 sRGB pixels.
    pub fn set_matcap_pixels(&mut self, queue: &wgpu::Queue, pixels: &[u8]) {
        self.write_matcap_layer(queue, 0, pixels);
    }

    /// Put a matcap in material slot `slot` (1 to [`MATERIAL_SLOTS`]), for
    /// pieces drawn with that [`DrawItem::material`].
    pub fn set_material_slot(&mut self, queue: &wgpu::Queue, slot: u32, pixels: &[u8]) {
        assert!((1..=MATERIAL_SLOTS).contains(&slot), "material slot out of range");
        self.write_matcap_layer(queue, slot, pixels);
    }

    fn write_matcap_layer(&mut self, queue: &wgpu::Queue, layer: u32, pixels: &[u8]) {
        assert_eq!(pixels.len(), (MATCAP_SIZE * MATCAP_SIZE * 4) as usize, "matcap must be MATCAP_SIZE² RGBA");
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.matcap,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(MATCAP_SIZE * 4), rows_per_image: None },
            wgpu::Extent3d { width: MATCAP_SIZE, height: MATCAP_SIZE, depth_or_array_layers: 1 },
        );
    }

    /// Drop GPU meshes for pieces that no longer exist.
    pub fn retain(&mut self, alive: impl Fn(u64) -> bool) {
        self.meshes.retain(|id, _| alive(*id));
        if self.uv_preview.mesh.as_ref().is_some_and(|(id, _)| !alive(*id)) {
            self.uv_preview.mesh = None;
        }
    }

    /// Upload the transforms of instance set `key` (surface instances): a
    /// [`DrawItem`] with `instances: Some(key)` then draws its mesh once per
    /// transform. The buffer grows by half again when it runs out, so
    /// changing the count doesn't reallocate every frame.
    pub fn set_instances(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, key: u64, transforms: &[glam::Mat4]) {
        let data: Vec<[f32; 16]> = transforms.iter().map(|m| m.to_cols_array()).collect();
        let count = data.len() as u32;
        let fits = self.instance_sets.get(&key).is_some_and(|s| s.capacity >= count.max(1));
        if !fits {
            let capacity = (count + count / 2).max(16);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("oxy instances"),
                size: capacity as u64 * 64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.instance_sets.insert(key, InstanceSet { buffer, capacity, count: 0, draw_limit: u32::MAX });
        }
        let set = self.instance_sets.get_mut(&key).expect("made above");
        if !data.is_empty() {
            queue.write_buffer(&set.buffer, 0, bytemuck::cast_slice(&data));
        }
        set.count = count;
    }

    /// Draw at most this many of the uploaded instances. The limit applies
    /// to later passes until it is updated, and needs no buffer upload.
    pub fn set_instance_draw_limit(&mut self, key: u64, limit: u32) {
        if let Some(set) = self.instance_sets.get_mut(&key) {
            set.draw_limit = limit;
        }
    }

    /// Drop instance sets whose key isn't `alive`.
    pub fn retain_instances(&mut self, alive: impl Fn(u64) -> bool) {
        self.instance_sets.retain(|k, _| alive(*k));
    }

    /// Set up `pass` to draw `item`: the plain or the instanced one of
    /// `pipelines` (switching only when it changes; `current` remembers
    /// which is set), and for an instanced item its transforms in vertex
    /// slot 1. Returns how many instances to draw, or None to skip the item
    /// (an empty or missing instance set).
    fn bind_instances<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        item: &DrawItem,
        current: &mut Option<bool>,
        pipelines: [&'p wgpu::RenderPipeline; 2],
    ) -> Option<u32> {
        let set = match item.instances {
            None => None,
            Some(key) => Some(self.instance_sets.get(&key).filter(|s| s.draw_count() > 0)?),
        };
        let want = set.is_some();
        if *current != Some(want) {
            pass.set_pipeline(pipelines[want as usize]);
            *current = Some(want);
        }
        match set {
            Some(s) => {
                pass.set_vertex_buffer(1, s.buffer.slice(..));
                Some(s.draw_count())
            }
            None => Some(1),
        }
    }

    /// Count each wgpu mesh buffer once, even when two pieces share its handle.
    /// Textures, staging, and driver allocations are outside this total.
    pub fn mesh_buffer_profile(&self) -> MeshBufferProfile {
        let mut buffers = Vec::new();
        for mesh in self.meshes.values() {
            buffers.push(&mesh.piece_uniforms);
            buffers.extend(mesh.vertices.iter().map(|page| page.buffer.as_ref()));
            for part in &mesh.partitions {
                buffers.extend([&part.indices, &part.face_colors]);
            }
            buffers.extend(mesh.line_indices.iter().flatten().map(|(lines, _)| lines));
        }
        buffers.sort_unstable();
        buffers.dedup();
        let (bytes, largest) = buffers
            .into_iter()
            .map(wgpu::Buffer::size)
            .fold((0, 0), |(total, largest), size| (total + size, largest.max(size)));
        let (resident_pages, tracked_pages) = self
            .meshes
            .values()
            .filter_map(|mesh| Some((mesh.vertices.len(), mesh.residency.as_ref()?.page_count())))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        MeshBufferProfile { meshes: self.meshes.len(), bytes, largest, resident_pages, tracked_pages }
    }

    /// Upload changes for one piece: full rebuild on a topology, face or
    /// hard-edge angle change, otherwise dirty chunks only. Returns the
    /// number of chunks uploaded.
    ///
    /// `split_angle_deg` is the hard-edge angle (see
    /// [`hard_edges::HardEdges::find`]). The buffers are rebuilt only when
    /// it differs from the angle this mesh was built with, so a slider that
    /// has not committed a new value costs nothing here.
    pub fn sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &mut Mesh,
        split_angle_deg: f32,
        wireframe: bool,
    ) -> usize {
        self.sync_view(device, queue, id, mesh, MeshView { split_angle_deg, wireframe, frustums: &[] })
    }

    /// Sync an ordinary world-space piece for the supplied cameras. An empty
    /// view list requests full geometry (e.g. for transformed instances).
    pub fn sync_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &mut Mesh,
        view: MeshView<'_>,
    ) -> usize {
        self.sync_with_budget(device, queue, id, mesh, view, residency::PAGE_CACHE_BYTES)
    }

    fn sync_with_budget(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &mut Mesh,
        view: MeshView<'_>,
        budget: u64,
    ) -> usize {
        self.sync_with_upload_limit(
            device,
            queue,
            id,
            mesh,
            view,
            PageUploadBudget { cache_bytes: budget, max_new_pages: usize::MAX, pending: None },
        )
    }

    /// For a caller that displays its own complete preview while
    /// the full mesh has visible pages pending. Returns the pending count.
    pub fn sync_view_step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &mut Mesh,
        view: MeshView<'_>,
        max_new_pages: std::num::NonZeroUsize,
    ) -> usize {
        let mut pending = 0;
        self.sync_with_upload_limit(
            device,
            queue,
            id,
            mesh,
            view,
            PageUploadBudget {
                cache_bytes: residency::PAGE_CACHE_BYTES,
                max_new_pages: max_new_pages.get(),
                pending: Some(&mut pending),
            },
        );
        pending
    }

    /// Whether an ordinary world-space view would page this mesh.
    pub fn needs_viewport_pages(device: &wgpu::Device, mesh: &Mesh) -> bool {
        residency::should_page(mesh, device.limits().max_buffer_size, residency::PAGE_CACHE_BYTES)
    }

    /// Enable timing for uploads on this renderer. Disabled by default unless
    /// built with the stroke profiler.
    pub fn set_page_upload_profiling(&mut self, enabled: bool) {
        self.page_upload_wait_ns = enabled.then(AtomicU64::default);
    }

    /// Time spent submitting uploads and waiting for earlier batches since
    /// the last read. Copies can overlap staging on the CPU.
    pub fn take_page_upload_wait(&self) -> Duration {
        self.page_upload_wait_ns
            .as_ref()
            .map_or(Duration::ZERO, |ns| Duration::from_nanos(ns.swap(0, Ordering::Relaxed)))
    }

    /// Resident and known detail pages for one mesh.
    pub fn resident_page_counts(&self, id: u64) -> Option<(usize, usize)> {
        let mesh = self.meshes.get(&id)?;
        Some((mesh.vertices.len(), mesh.residency.as_ref()?.page_count()))
    }

    fn sync_with_upload_limit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &mut Mesh,
        view: MeshView<'_>,
        upload: PageUploadBudget<'_>,
    ) -> usize {
        let MeshView { split_angle_deg, wireframe, frustums } = view;
        let split_angle_deg = hard_edges::clamp_split_angle(split_angle_deg);
        let want_wireframe = wireframe && mesh.triangle_count() <= MAX_WIREFRAME_TRIANGLES;
        let topology = mesh.topology_version();
        let faces = mesh.face_version();
        let share = mesh.viewport_share();
        let cached = self.meshes.get(&id);
        let layout_matches = |g: &GpuMesh| {
            g.topology_version == topology && g.face_version == faces && (g.split_angle - split_angle_deg).abs() <= 1e-3
        };
        let stream = (!frustums.is_empty() || cached.is_some_and(|g| g.residency.is_some()))
            && residency::should_page(mesh, device.limits().max_buffer_size, upload.cache_bytes);
        let rebuild = cached.is_none_or(|g| !layout_matches(g) || g.residency.is_some() != stream);
        let reusable =
            share.filter(|_| rebuild || cached.is_some_and(|g| g.viewport_share != share)).and_then(|share| {
                self.meshes.iter().find_map(|(&other, g)| {
                    (other != id
                        && g.viewport_share == Some(share)
                        && layout_matches(g)
                        && g.residency.is_some() == stream)
                        .then_some(g)
                })
            });
        let reused = reusable.is_some();
        if rebuild || reused {
            let mut residency = None;
            let piece_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("oxy piece uniforms"),
                size: std::mem::size_of::<PieceUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let (vertices, partitions, group_lut, hard, copy_fans) = if let Some(source) = reusable {
                residency = source.residency.clone();
                let partitions = source
                    .partitions
                    .iter()
                    .map(|part| {
                        let mut shared = self.bind_partition(
                            device,
                            &piece_uniforms,
                            part.indices.clone(),
                            (part.index_count, part.index_format),
                            part.face_colors.clone(),
                            part.page,
                        );
                        shared.draw = part.draw;
                        shared
                    })
                    .collect();
                (
                    source.vertices.clone(),
                    partitions,
                    source.group_lut.clone(),
                    Arc::clone(&source.hard),
                    source.copy_fans.clone(),
                )
            } else {
                let max_group = mesh.groups().iter().copied().max().unwrap_or(0) as usize;
                let mut lut: Vec<u32> = (0..=max_group).map(|g| group_color(g as u32)).collect();
                let vertex_lut: &[u32] = if self.exact_face_colors { &[] } else { &lut };
                let hard = Arc::new(hard_edges::HardEdges::find(mesh, split_angle_deg));
                let paged = stream
                    || hard.vertex_count() as u64 * size_of::<GpuVertex>() as u64 > device.limits().max_buffer_size;
                let copy_fans = paged.then(|| vertex_pages::copy_fans(&hard));
                let plan = self.partition_plan(device, mesh, paged);
                let (partitions, vertices) = if stream {
                    residency = Some(PageCache::new(mesh, plan));
                    (Vec::new(), Vec::new())
                } else {
                    let single = (!paged).then(|| upload_initial_vertices(device, mesh, vertex_lut, &hard));
                    let (partitions, mut vertices) = self.upload_partitions(
                        device,
                        PartitionMesh { mesh, hard: &hard, lut: &lut, uniforms: &piece_uniforms },
                        &plan,
                        copy_fans.as_deref().map(|fans| (fans, queue)),
                        plan.ranges(mesh.triangle_count()),
                    );
                    if let Some(buffer) = single {
                        vertices.push(VertexPage { buffer: Arc::new(buffer), layout: None });
                    }
                    (partitions, vertices)
                };
                if self.exact_face_colors && !stream {
                    lut = Vec::new();
                }
                (vertices, partitions, lut, hard, copy_fans)
            };
            let line_indices = if want_wireframe {
                reusable
                    .filter(|g| g.wireframe)
                    .map_or_else(|| upload_wire_pages(device, mesh, &vertices, &hard), |g| g.line_indices.clone())
            } else {
                Vec::new()
            };
            self.meshes.insert(
                id,
                GpuMesh {
                    vertices,
                    partitions,
                    line_indices,
                    copy_fans,
                    residency,
                    piece_uniforms,
                    uploaded_piece_uniforms: None,
                    topology_version: topology,
                    face_version: faces,
                    viewport_share: share,
                    group_lut,
                    hard,
                    split_angle: split_angle_deg,
                    wireframe: want_wireframe,
                },
            );
            if !stream {
                let chunks = mesh.take_dirty().len();
                return if reused { 0 } else { chunks };
            }
        }
        if stream {
            return self.sync_resident_pages(
                device,
                queue,
                id,
                mesh,
                ResidentSync { views: frustums, wireframe: want_wireframe, upload, reused },
            );
        }
        let gpu = self.meshes.get_mut(&id).expect("cached mesh");
        if gpu.wireframe != want_wireframe {
            gpu.line_indices =
                if want_wireframe { upload_wire_pages(device, mesh, &gpu.vertices, &gpu.hard) } else { Vec::new() };
            gpu.wireframe = want_wireframe;
        }
        gpu.viewport_share = share;
        let dirty = mesh.take_dirty();
        let runs = dirty_vertex_runs(mesh, &dirty);
        if runs.is_empty() {
            return dirty.len();
        }
        if let Some(copy_fans) = &gpu.copy_fans {
            PageVertices { mesh, lut: &gpu.group_lut, hard: &gpu.hard, copy_fans }.update(
                device,
                queue,
                &mut gpu.vertices,
                &runs,
            );
            return dirty.len();
        }
        let vertices = &mut gpu.vertices[0].buffer;
        detach_vertices(device, queue, vertices);
        let m = mesh;
        let stride = std::mem::size_of::<GpuVertex>() as u64;
        for run in runs {
            let fans = gpu.hard.fans_in(run.start as u32..run.end as u32);
            if run.len() <= 4096
                && fans.is_empty()
                && let Some(mut staging) = queue.write_buffer_with(
                    vertices,
                    run.start as u64 * stride,
                    wgpu::BufferSize::new(run.len() as u64 * stride).expect("nonempty dirty run"),
                )
            {
                // Build ordinary vertices directly in the upload allocation.
                // Hard-edge runs below also need their packed vertices in CPU memory.
                pack_vertex_run(m, run.start, &gpu.group_lut, staging.slice(..));
                continue;
            }
            let mut staging: Vec<GpuVertex> = if run.len() > 4096 {
                run.clone().into_par_iter().map(|i| vertex(m, i, &gpu.group_lut)).collect()
            } else {
                run.clone().map(|i| vertex(m, i, &gpu.group_lut)).collect()
            };
            // Hard edges in this run: their fans' normals, and their copies
            // (which are a run of their own, see HardEdges).
            let mut copies: Vec<GpuVertex> = Vec::new();
            let mut first_copy = None;
            for i in fans {
                let f = &gpu.hard.fans[i];
                let mut v = staging[f.vertex as usize - run.start];
                v.normal = gpu.hard.normal(m, i).to_array();
                if f.gpu == f.vertex {
                    staging[f.vertex as usize - run.start] = v;
                } else {
                    first_copy.get_or_insert(f.gpu);
                    copies.push(v);
                }
            }
            queue.write_buffer(vertices, run.start as u64 * stride, bytemuck::cast_slice(&staging));
            if let Some(first) = first_copy {
                queue.write_buffer(vertices, first as u64 * stride, bytemuck::cast_slice(&copies));
            }
        }
        dirty.len()
    }

    fn partition_plan(&self, device: &wgpu::Device, mesh: &Mesh, paged: bool) -> PartitionPlan {
        let limits = device.limits();
        let index_capacity = limits.max_buffer_size / size_of::<[u32; 3]>() as u64;
        let triangle_limit = PARTITION_TRIANGLES.min(index_capacity as usize);
        let uniform_group = if self.exact_face_colors {
            mesh.groups().first().copied().filter(|&g| mesh.groups().iter().all(|&id| id == g))
        } else {
            None
        };
        let per_face_colors = self.exact_face_colors && uniform_group.is_none();
        // A single group across the mesh needs one color, even on the exact shader path.
        let uniform_color = uniform_group.filter(|&g| g != 0).map(|g| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oxy uniform face color"),
                contents: bytemuck::bytes_of(&group_color(g)),
                usage: wgpu::BufferUsages::STORAGE,
            })
        });
        let triangle_limit = if per_face_colors {
            let face_capacity =
                limits.max_buffer_size.min(limits.max_storage_buffer_binding_size) / size_of::<u32>() as u64;
            triangle_limit.min(face_capacity as usize)
        } else {
            triangle_limit
        };
        // A triangle can contribute three distinct vertices, even on a
        // disconnected mesh. Reserve enough room for that worst case.
        let triangle_limit = if paged {
            triangle_limit.min((limits.max_buffer_size / (3 * size_of::<GpuVertex>()) as u64) as usize)
        } else {
            triangle_limit
        };
        PartitionPlan { triangle_limit, per_face_colors, uniform_color, any_hidden: mesh.any_hidden() }
    }

    fn upload_partitions(
        &self,
        device: &wgpu::Device,
        source: PartitionMesh<'_>,
        plan: &PartitionPlan,
        paging: Option<(&[u32], &wgpu::Queue)>,
        ranges: impl IntoIterator<Item = std::ops::Range<usize>>,
    ) -> (Vec<GpuPartition>, Vec<VertexPage>) {
        let PartitionMesh { mesh, hard, lut, uniforms: piece_uniforms } = source;
        let PartitionPlan { per_face_colors, uniform_color, any_hidden, .. } = plan;
        let any_hidden = *any_hidden;
        let remap_indices = any_hidden || !hard.is_empty() || paging.is_some();
        let mut remapped = Vec::new();
        let mut compact_indices = Vec::new();
        let mut colors = Vec::new();
        let mut partitions = Vec::new();
        let mut pages = Vec::new();
        let mut previous_upload = None;
        let mut pending_bytes = 0;
        const UPLOAD_BATCH_BYTES: u64 = 32 * 1024 * 1024;
        // Visit source faces in order so draw indices, corner UVs, and primitive colors stay aligned.
        for range in ranges {
            let triangles = &mesh.triangles[range.clone()];
            let visible = range.clone().filter(|&t| !any_hidden || !mesh.hidden()[t]);
            let page = pages.len();
            let indices = if remap_indices {
                remapped.clear();
                if !any_hidden && hard.is_empty() {
                    remapped.extend_from_slice(triangles);
                } else {
                    remapped.extend(visible.clone().map(|t| hard.remap(t as u32, mesh.triangles[t])));
                }
                if let Some((copy_fans, _)) = paging.filter(|_| !remapped.is_empty()) {
                    let owned = (!any_hidden
                        && hard.is_empty()
                        && range.start.is_multiple_of(oxy_mesh::CHUNK_TRIANGLES)
                        && (range.end == mesh.triangle_count() || range.end.is_multiple_of(oxy_mesh::CHUNK_TRIANGLES)))
                    .then(|| {
                        let first = mesh.triangle_chunk(range.start as u32) as usize;
                        let last = mesh.triangle_chunk((range.end - 1) as u32) as usize;
                        mesh.chunks[first].vertices.start..mesh.chunks[last].vertices.end
                    });
                    let layout = PageLayout::remap(&mut remapped, range.clone(), owned);
                    let lut = if self.exact_face_colors { &[] } else { lut };
                    pages.push(PageVertices { mesh, lut, hard, copy_fans }.upload(device, layout));
                }
                remapped.as_slice()
            } else {
                triangles
            };
            if indices.is_empty() {
                continue;
            }
            let (index_format, index_bytes) = if paging.is_some()
                && pages[page].layout.as_ref().expect("paged layout").ids.len() <= usize::from(u16::MAX) + 1
            {
                compact_indices.clear();
                compact_indices.extend(indices.as_flattened().iter().map(|&v| v as u16));
                (wgpu::IndexFormat::Uint16, bytemuck::cast_slice(compact_indices.as_slice()))
            } else {
                (wgpu::IndexFormat::Uint32, bytemuck::cast_slice(indices))
            };
            let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oxy partition indices"),
                contents: index_bytes,
                usage: wgpu::BufferUsages::INDEX,
            });
            let faces = per_face_colors.then(|| {
                let color = |t: usize| {
                    let g = mesh.groups()[t];
                    lut.get(g as usize).copied().unwrap_or_else(|| group_color(g))
                };
                if any_hidden {
                    colors.clear();
                    colors.extend(visible.map(color));
                } else {
                    range.into_par_iter().map(color).collect_into_vec(&mut colors);
                }
                debug_assert_eq!(colors.len(), indices.len());
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("oxy partition face colors"),
                    contents: bytemuck::cast_slice(&colors),
                    usage: wgpu::BufferUsages::STORAGE,
                })
            });
            let face_colors =
                faces.or_else(|| uniform_color.clone()).unwrap_or_else(|| self.default_face_colors.clone());
            if paging.is_some() {
                pending_bytes += pages[page].buffer.size() + index_buffer.size() + face_colors.size();
            }
            partitions.push(self.bind_partition(
                device,
                piece_uniforms,
                index_buffer,
                ((indices.len() * 3) as u32, index_format),
                face_colors,
                page,
            ));
            if let Some((_, queue)) = paging
                && pending_bytes >= UPLOAD_BATCH_BYTES
            {
                // Keep mapped staging bounded while overlapping the transfer
                // of the previous batch with CPU packing of the next one.
                let measurement = self.page_upload_wait_ns.as_ref().map(|ns| (ns, Instant::now()));
                let submitted = queue.submit([]);
                if let Some(previous) = previous_upload.replace(submitted) {
                    let _ = device.poll(wgpu::PollType::Wait { submission_index: Some(previous), timeout: None });
                }
                if let Some((ns, start)) = measurement {
                    ns.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
                }
                pending_bytes = 0;
            }
        }
        if let Some((_, queue)) = paging
            && pending_bytes > 0
        {
            // Later draws submit on this queue and wait for these copies in order.
            let measurement = self.page_upload_wait_ns.as_ref().map(|ns| (ns, Instant::now()));
            queue.submit([]);
            if let Some((ns, start)) = measurement {
                ns.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
        }
        (partitions, pages)
    }

    fn bind_partition(
        &self,
        device: &wgpu::Device,
        piece_uniforms: &wgpu::Buffer,
        indices: wgpu::Buffer,
        (index_count, index_format): (u32, wgpu::IndexFormat),
        face_colors: wgpu::Buffer,
        page: usize,
    ) -> GpuPartition {
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oxy piece partition"),
            layout: &self.piece_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: piece_uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: face_colors.as_entire_binding() },
            ],
        });
        GpuPartition { page, draw: true, indices, index_count, index_format, face_colors, bind_group }
    }

    pub fn clear_base_color_preview(&mut self) {
        self.uv_preview.mesh = None;
    }

    /// Called after the ordinary mesh sync. The optional Paint preview
    /// keeps its own corner vertices, leaving sculpt mesh buffers untouched.
    pub fn sync_base_color(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &Mesh,
        previews: TexturePreviews<'_>,
        inspection: Option<UvInspection<'_>>,
    ) {
        self.sync_uv_preview(device, queue, id, mesh, previews, inspection, None);
    }

    /// Display region labels even on a mesh that has no UV coordinates.
    pub fn sync_seam_regions(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &Mesh,
        regions: SeamRegionPreview<'_>,
    ) {
        let inspection = UvInspection { islands: regions.ids, selected: regions.selected, checker: false, draft: None };
        self.sync_uv_preview(
            device,
            queue,
            id,
            mesh,
            TexturePreviews::default(),
            Some(inspection),
            Some(regions.revision),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_uv_preview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &Mesh,
        previews: TexturePreviews<'_>,
        inspection: Option<UvInspection<'_>>,
        regions: Option<u64>,
    ) {
        let inspection = inspection.filter(|state| state.islands.len() == mesh.triangle_count());
        let draft =
            inspection.and_then(|state| state.draft).filter(|draft| draft.corners.len() == mesh.triangle_count());
        let corners = draft.map_or_else(|| mesh.uvs(), |draft| draft.corners);
        let Some(gpu) = self.meshes.get(&id).filter(|_| {
            (previews.base_color.is_some() || previews.material.is_some() || inspection.is_some())
                && (regions.is_some() || !corners.is_empty())
                && mesh.triangle_count() <= oxy_mesh::render_material::MAX_TEXTURE_PAINT_TRIANGLES
        }) else {
            self.uv_preview.mesh = None;
            return;
        };
        let corners_bytes =
            gpu.partitions.iter().map(|part| u64::from(part.index_count)).sum::<u64>() * size_of::<UvVertex>() as u64;
        if gpu.partitions.is_empty()
            || corners_bytes > device.limits().max_buffer_size
            || gpu.topology_version != mesh.topology_version()
            || gpu.face_version != mesh.face_version()
        {
            self.uv_preview.mesh = None;
            return;
        }
        let selected = inspection.and_then(|state| state.selected).unwrap_or(0);
        let component_fill = regions.is_none() && selected == UvInspection::COMPLETE_FACE;
        let checks = regions.is_none() && selected == UvInspection::CHECKS;
        let textures = [previews.base_color, previews.material].map(|preview| {
            preview
                .filter(|_| draft.is_none() || component_fill || checks)
                .map(|preview| match preview {
                    BaseColorPreview::Stored { texture, baked_vertex_color } => {
                        (texture.size, &*texture.rgb, BaseColorSource::Stored(texture.rgb.clone()), baked_vertex_color)
                    }
                    BaseColorPreview::Stroke { size, rgb, revision, baked_vertex_color } => {
                        (size, rgb, BaseColorSource::Stroke(revision), baked_vertex_color)
                    }
                })
                .filter(|(size, rgb, _, _)| {
                    oxy_mesh::render_material::RenderTexture::byte_count(*size) == Some(rgb.len())
                })
        });
        let sizes = textures.each_ref().map(|texture| texture.as_ref().map_or([1, 1], |(size, _, _, _)| *size));
        let islands = inspection.map(|state| state.islands);
        let display = [
            u32::from(textures[0].is_some()),
            if regions.is_some() { 2 } else { u32::from(inspection.is_some_and(|state| state.checker)) },
            selected,
            u32::from(textures[0].as_ref().is_some_and(|(_, _, _, baked)| *baked))
                | (u32::from(textures[1].is_some()) << 1)
                | (u32::from(component_fill) << 2)
                | (u32::from(checks) << 3),
        ];
        let geometry = (
            mesh.topology_version(),
            mesh.face_version(),
            mesh.edit_version(),
            mesh.uv_version(),
            gpu.split_angle.to_bits(),
            match (regions, draft, islands) {
                (Some(revision), _, _) => UvLabels::Regions(revision),
                (_, Some(draft), _) => UvLabels::Draft(draft.revision),
                (_, _, Some(_)) => UvLabels::Islands,
                _ => UvLabels::None,
            },
        );
        let uv = &mut self.uv_preview;
        if uv.mesh.as_ref().is_none_or(|(piece, _)| *piece != id) {
            let images = [UvImage::new(device, sizes[0], true), UvImage::new(device, sizes[1], false)];
            let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oxy UV inspection settings"),
                contents: bytemuck::cast_slice(&display),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let group = uv_image_group(device, &uv.layout, &uv.sampler, &images, &params);
            uv.mesh = Some((
                id,
                UvMesh {
                    vertices: uv_vertices(device, mesh, gpu, corners, islands),
                    geometry,
                    params,
                    display,
                    images,
                    group,
                },
            ));
        }
        let (_, current) = uv.mesh.as_mut().expect("preview created above");
        if current.geometry != geometry {
            current.vertices = uv_vertices(device, mesh, gpu, corners, islands);
            current.geometry = geometry;
        }
        if current.display != display {
            queue.write_buffer(&current.params, 0, bytemuck::cast_slice(&display));
            current.display = display;
        }
        let mut rebind = false;
        for (slot, (image, (size, texture))) in
            current.images.iter_mut().zip(sizes.into_iter().zip(textures)).enumerate()
        {
            if image.size != size {
                *image = UvImage::new(device, size, slot == 0);
                rebind = true;
            }
            if let Some((_, rgb, source, _)) = texture {
                image.upload(queue, rgb, source);
            }
        }
        if rebind {
            current.group = uv_image_group(device, &uv.layout, &uv.sampler, &current.images, &current.params);
        }
    }

    /// Shadow maps of `size` (or the 1x1 stand-in when no light casts
    /// shadows), rebuilding the viewport bind group when they change.
    fn ensure_shadow_maps(&mut self, device: &wgpu::Device, size: u32) {
        if self.shadow_maps.size == size {
            return;
        }
        self.shadow_maps = shadow_maps(device, size, lighting::MAX_LIGHTS as u32);
        self.bind_group = viewport_bind_group(
            device,
            &self.viewport_layout,
            &self.uniforms,
            &self.matcap_view,
            &self.matcap_sampler,
            &self.shadow_maps.array,
            &self.shadow_sampler,
        );
    }

    fn ensure_depth(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.depth.as_ref().is_some_and(|d| d.1 == width && d.2 == height) {
            return;
        }
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oxy depth"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.depth = Some((tex.create_view(&Default::default()), width, height));
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.targets.as_ref().is_some_and(|t| t.size == (width, height)) {
            return;
        }
        let make = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let color = make("oxy scene color", self.color_format);
        let normal_depth = make("oxy normal depth", NORMAL_DEPTH_FORMAT);
        let ao = make("oxy ambient occlusion", AO_FORMAT);
        let ao_group = self.post_group(device, &color, &normal_depth, &self.dummy_ao);
        let composite_group = self.post_group(device, &color, &normal_depth, &ao);
        self.targets = Some(ShadingTargets {
            size: (width, height),
            color,
            normal_depth,
            ao,
            ao_group,
            composite_group,
            glass_back: None,
            antialias: None,
        });
    }

    fn ensure_antialias_target(&mut self, device: &wgpu::Device, enabled: bool) {
        let t = self.targets.as_ref().expect("ensured");
        if t.antialias.is_some() == enabled {
            return;
        }
        let antialias = enabled.then(|| {
            let color = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("oxy composited viewport color"),
                    size: wgpu::Extent3d { width: t.size.0, height: t.size.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.color_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let group = self.post_group(device, &color, &t.normal_depth, &self.dummy_ao);
            AntialiasTarget { color, group }
        });
        self.targets.as_mut().expect("ensured").antialias = antialias;
    }

    fn post_group(
        &self,
        device: &wgpu::Device,
        color: &wgpu::TextureView,
        normal_depth: &wgpu::TextureView,
        extra: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oxy post bind group"),
            layout: &self.post_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.post_uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(color) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(normal_depth) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(extra) },
            ],
        })
    }

    fn ensure_glass_back(&mut self, device: &wgpu::Device, needs_normals: bool) {
        let t = self.targets.as_ref().expect("ensured");
        if t.glass_back.as_ref().is_some_and(|back| back.has_normals || !needs_normals) {
            return;
        }
        let (width, height) = t.size;
        let make = |label, format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let format = if needs_normals { NORMAL_DEPTH_FORMAT } else { wgpu::TextureFormat::R32Float };
        let surfaces = make("oxy glass back surfaces", format, wgpu::TextureUsages::TEXTURE_BINDING);
        let depth_test = t.glass_back.as_ref().map_or_else(
            || make("oxy glass exit depth test", DEPTH_FORMAT, wgpu::TextureUsages::empty()),
            |back| back.depth_test.clone(),
        );
        let group = self.post_group(device, &t.color, &t.normal_depth, &surfaces);
        self.targets.as_mut().expect("ensured").glass_back =
            Some(GlassBackTargets { surfaces, has_normals: needs_normals, depth_test, group });
    }

    fn draw_meshes<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        items: impl Iterator<Item = &'p DrawItem>,
        pipelines: [&'p wgpu::RenderPipeline; 2],
        uv_pipeline: Option<&'p wgpu::RenderPipeline>,
    ) {
        let mut instanced = None;
        for item in items {
            let Some(gpu) = self.meshes.get(&item.id) else { continue };
            if gpu.partitions.is_empty() {
                continue;
            }
            if let Some(pipeline) = uv_pipeline
                && item.instances.is_none()
                && !item.kind.is_preview()
                && !item.color_map
                && let Some((_, uv)) = self.uv_preview.mesh.as_ref().filter(|(id, _)| *id == item.id)
            {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(2, &uv.group, &[]);
                pass.set_vertex_buffer(0, uv.vertices.slice(..));
                let mut first = 0;
                for part in &gpu.partitions {
                    if part.draw {
                        pass.set_bind_group(1, &part.bind_group, &[]);
                        pass.draw(first..first + part.index_count, 0..1);
                    }
                    first += part.index_count;
                }
                instanced = None;
                continue;
            }
            let Some(count) = self.bind_instances(pass, item, &mut instanced, pipelines) else {
                continue;
            };
            gpu.draw_partitions(pass, count, true);
        }
    }

    fn draw_wires<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        items: impl Iterator<Item = &'p DrawItem>,
        all_wires: bool,
    ) {
        let mut instanced = None;
        for item in items.filter(|i| all_wires || i.wireframe) {
            let Some(gpu) = self.meshes.get(&item.id) else { continue };
            let Some(part) = gpu.partitions.first().filter(|_| !gpu.line_indices.is_empty()) else {
                continue;
            };
            let Some(count) = self.bind_instances(
                pass,
                item,
                &mut instanced,
                [&self.wireframe_pipeline, &self.wireframe_pipeline_instanced],
            ) else {
                continue;
            };
            pass.set_bind_group(1, &part.bind_group, &[]);
            for (index, (page, lines)) in gpu.vertices.iter().zip(&gpu.line_indices).enumerate() {
                if let Some((lines, count_indices)) = lines
                    && (gpu.residency.is_none() || gpu.partitions[index].draw)
                {
                    pass.set_vertex_buffer(0, page.buffer.slice(..));
                    pass.set_index_buffer(lines.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..*count_indices, 0, 0..count);
                }
            }
        }
    }

    /// Set the reference for the next pane. True while its order is being prepared.
    pub fn set_splat_reference(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pane: usize,
        view: Option<SplatView>,
        camera: &Camera,
        viewport: [f32; 4],
    ) -> bool {
        self.splats.update(device, queue, pane, view, camera.forward(), || {
            camera.view_projection((viewport[2] / viewport[3].max(1.0)).max(1e-3))
        })
    }

    /// Clear the target and draw the given pieces into its viewport rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &RenderTarget<'_>,
        camera: &Camera,
        settings: &ViewSettings,
        items: &[DrawItem],
    ) {
        let RenderTarget { view: output, size: target_size, viewport, clear } = *target;
        self.ensure_depth(device, target_size.0.max(1), target_size.1.max(1));
        let aspect = (viewport[2] / viewport[3].max(1.0)).max(1e-3);
        let draw_sdf = self
            .sdf_preview
            .as_ref()
            .is_some_and(|sdf| sdf.prepare(queue, camera, glam::Vec2::new(viewport[2], viewport[3])));
        // Lights: resolved against the scene and camera, plus the shadow
        // maps they need (none unless a light casts shadows).
        let lit = settings.lighting.enabled;
        let (scene_frame, cam_frame) = (
            settings.scene_bounds.map_or(lighting::SceneFrame { center: glam::Vec3::ZERO, size: 2.0 }, |(a, b)| {
                lighting::SceneFrame::from_bounds(glam::Vec3::from_array(a), glam::Vec3::from_array(b))
            }),
            lighting::CameraFrame::new(camera.forward(), camera.up()),
        );
        let shadows =
            if lit { lighting::shadow_views(&settings.lighting, &scene_frame, &cam_frame) } else { Vec::new() };
        self.ensure_shadow_maps(
            device,
            if shadows.is_empty() { 1 } else { settings.lighting.shadow_size.clamp(256, 4096) },
        );
        let mut gpu_lighting = if lit {
            lighting::pack(&settings.lighting, &scene_frame, &cam_frame, camera.view(), &shadows)
        } else {
            lighting::GpuLighting::off()
        };
        if !lit && self.uv_preview.mesh.as_ref().is_some_and(|(_, mesh)| mesh.display[3] & 2 != 0) {
            gpu_lighting = lighting::pack(
                &lighting::Lighting { enabled: true, ..lighting::Lighting::default() },
                &scene_frame,
                &cam_frame,
                camera.view(),
                &[],
            );
            // The paint piece is lit in its UV shader. The rest of the scene keeps its matcap.
            gpu_lighting.params[0] = 0.0;
        }
        gpu_lighting.up[3] = if camera.orthographic { 1.0 } else { 0.0 };
        for (i, s) in shadows.iter().enumerate() {
            queue.write_buffer(
                &self.shadow_matrices,
                i as u64 * SHADOW_STRIDE,
                bytemuck::bytes_of(&s.matrix.to_cols_array()),
            );
        }
        let u = Uniforms {
            view_proj: camera.view_projection(aspect).to_cols_array_2d(),
            view: camera.view().to_cols_array_2d(),
            params: [
                if settings.flat_shading { 1.0 } else { 0.0 },
                if settings.show_mask { 1.0 } else { 0.0 },
                aspect,
                if settings.background_style == BackgroundStyle::Flat { 1.0 } else { 0.0 },
            ],
            mask_color: [0.25, 0.3, 0.45, 1.0],
            bg_center: rgba(settings.background_center),
            bg_edge: rgba(settings.background),
            wireframe_color: rgba(settings.wireframe_color),
            floor: settings.floor.map_or([0.0; 4], |f| [f.height, f.cell, f.radius, f.plane]),
            floor_center: {
                let [x, z] = settings.floor.map_or([0.0; 2], |f| f.center);
                [x, z, if settings.show_vertex_color { 1.0 } else { 0.0 }, viewport[3].max(1.0)]
            },
            lighting: gpu_lighting,
        };
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        let multiple = items.len() + usize::from(draw_sdf) > 1;
        let [r, g, b] = settings.inactive_color.map(|v| v.clamp(0.0, 1.0).powf(2.2));
        let inactive_color = [r, g, b, 0.0];
        for item in items {
            if let Some(gpu) = self.meshes.get_mut(&item.id) {
                let flags = [
                    if settings.show_groups { 1.0 } else { 0.0 },
                    // 2 = preview glaze, 1 = active, 0 = inactive (dimmed).
                    item.shading_code(multiple),
                    if settings.wireframe || item.wireframe { 1.0 } else { 0.0 },
                    if settings.wireframe {
                        settings.wireframe_opacity
                    } else if item.wireframe {
                        ITEM_WIREFRAME_OPACITY
                    } else {
                        0.0
                    },
                ];
                let material = [
                    item.material.min(MATERIAL_SLOTS) as f32,
                    settings.inactive_look.code(),
                    settings.inactive_strength.clamp(0.0, 1.0),
                    if item.color_map { 1.0 } else { 0.0 },
                ];
                let (glass_tint, glass_surface) =
                    item.glass.map_or(([0.0; 4], [0.0; 4]), |glass| glass.uniforms(item.instances.is_some()));
                let (fur_root, fur_tip) = item.fur_colors.map_or(([0.0; 4], [0.0; 4]), |colors| {
                    let linear = |rgb: [u8; 3], parameter| {
                        let [r, g, b] = rgb.map(|value| (f32::from(value) / 255.0).powf(2.2));
                        [r, g, b, parameter]
                    };
                    let center = f32::from(colors.center.min(100)) * 0.01;
                    let spread = f32::from(colors.spread.clamp(1, 100)) * 0.01;
                    (linear(colors.root, 1.0 + center), linear(colors.tip.unwrap_or(colors.root), spread))
                });
                let matcap_color = self.piece_matcap_colors.get(&item.id).copied().unwrap_or(if item.material == 0 {
                    self.scene_matcap_color
                } else {
                    [1.0; 4]
                });
                let uniforms = PieceUniforms {
                    flags,
                    material,
                    inactive_color,
                    glass_tint,
                    glass_surface,
                    fur_root,
                    fur_tip,
                    matcap_color,
                };
                let bytes = bytemuck::bytes_of(&uniforms);
                // Camera movement changes the view uniforms above. Upload
                // per-piece state only when the shader would see new bytes.
                if gpu.uploaded_piece_uniforms.as_ref().is_none_or(|previous| bytemuck::bytes_of(previous) != bytes) {
                    queue.write_buffer(&gpu.piece_uniforms, 0, bytes);
                    gpu.uploaded_piece_uniforms = Some(uniforms);
                }
            }
        }

        let (w, h) = (target_size.0 as f32, target_size.1 as f32);
        let x = viewport[0].clamp(0.0, w - 1.0);
        let y = viewport[1].clamp(0.0, h - 1.0);
        let vw = viewport[2].min(w - x).max(1.0);
        let vh = viewport[3].min(h - y).max(1.0);
        let interactive_sdf = draw_sdf
            && self
                .sdf_preview
                .as_mut()
                .is_some_and(|sdf| sdf.trace_interactive(device, encoder, &self.bind_group, [vw, vh]));

        let proj = camera.projection(aspect).to_cols_array_2d();
        let shading = [settings.ambient_occlusion.clamp(0.0, 1.0), settings.cavity.clamp(0.0, 1.0)];
        let post = PostUniforms {
            proj: [1.0 / proj[0][0], 1.0 / proj[1][1], if camera.orthographic { 1.0 } else { 0.0 }, 0.0],
            viewport: [x, y, vw, vh],
            // The obscurance radius follows the camera distance, so it picks
            // up broad forms when zoomed out and fine detail when zoomed in.
            params: [shading[0], shading[1], camera.distance * 0.035, camera.distance],
        };
        queue.write_buffer(&self.post_uniforms, 0, bytemuck::bytes_of(&post));
        self.ensure_targets(device, target_size.0.max(1), target_size.1.max(1));
        self.ensure_antialias_target(device, settings.anti_aliasing);
        let operand = |item: &DrawItem| item.kind == DrawKind::OperandPreview;
        let ghosted = |item: &DrawItem| settings.xray && settings.xray_scope.includes(item);
        let refractive = |item: &DrawItem| item.glass.is_some() && !item.color_map && !ghosted(item) && !operand(item);
        // A shared image cannot pair overlapping instances with their own back faces.
        let back_faces = |item: &DrawItem| {
            item.instances.is_none() && item.glass.is_some_and(|glass| glass.absorbs() || glass.uses_exit_refraction())
        };
        let draw_back_faces = items.iter().any(|item| refractive(item) && back_faces(item));
        let simple_glass = |item: &DrawItem| refractive(item) && !back_faces(item);
        if draw_back_faces {
            let needs_normals = items.iter().any(|item| {
                refractive(item)
                    && item.instances.is_none()
                    && item.glass.is_some_and(GlassMaterial::uses_exit_refraction)
            });
            self.ensure_glass_back(device, needs_normals);
        }
        let t = self.targets.as_ref().expect("ensured");
        let target = t.antialias.as_ref().map_or(output, |aa| &aa.color);

        let [r, g, b] = settings.background;
        let bg = wgpu::Color { r, g, b, a: 1.0 };
        let depth = &self.depth.as_ref().expect("ensured").0;
        let attachment = |view, load| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })
        };
        let final_load = if clear { wgpu::LoadOp::Clear(bg) } else { wgpu::LoadOp::Load };
        let output_load = if t.antialias.is_some() { wgpu::LoadOp::Clear(bg) } else { final_load };
        let transparent = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let opaque = || items.iter().filter(|item| !operand(item) && !ghosted(item) && !refractive(item));
        let opacity = f64::from(settings.xray_opacity.clamp(0.0, 1.0));
        let draw_xray = opacity > 0.0 && items.iter().any(ghosted);
        let draw_glass = items.iter().any(refractive);
        let draw_modeling =
            self.modeling.shown(items.iter().filter(|item| !operand(item) && (!ghosted(item) || opacity > 0.0)));
        let (mesh_pipeline, uv_pipeline) = if settings.backface_culling {
            (&self.pipeline_culled, &self.uv_preview.pipeline_culled)
        } else {
            (&self.pipeline, &self.uv_preview.pipeline)
        };
        let mesh_pipelines = [mesh_pipeline, &self.pipeline_instanced];
        let all_wires = settings.wireframe && settings.wireframe_opacity > 0.001;
        // 0. Shadow maps: the opaque pieces, depth only, from each light.
        for (i, _) in shadows.iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_maps.layers[i],
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.shadow_group, &[(i as u64 * SHADOW_STRIDE) as u32]);
            let mut instanced = None;
            for item in opaque() {
                let Some(gpu) = self.meshes.get(&item.id) else { continue };
                if gpu.partitions.is_empty() || item.kind.is_preview() {
                    continue;
                }
                let Some(count) = self.bind_instances(
                    &mut pass,
                    item,
                    &mut instanced,
                    [&self.shadow_pipeline, &self.shadow_pipeline_instanced],
                ) else {
                    continue;
                };
                gpu.draw_partitions(&mut pass, count, false);
            }
        }
        // With shading off, the matcap pass draws straight into the window
        // (no offscreen copy), so turning shading off costs nothing.
        // Only opaque surfaces contribute to screen-space shading.
        let has_opaque = draw_sdf || opaque().next().is_some();
        let draw_ao = has_opaque && shading[0] > 0.0;
        let shaded = draw_ao || (has_opaque && shading[1] > 0.0);
        let offscreen = shaded || draw_glass;
        let scene_color = if offscreen { &t.color } else { target };
        {
            // 1. Matcap shading into the color + normal/depth targets.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy viewport pass"),
                color_attachments: &[
                    attachment(scene_color, if offscreen { wgpu::LoadOp::Clear(bg) } else { output_load }),
                    attachment(&t.normal_depth, transparent),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: if draw_xray || draw_glass || draw_modeling {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_pipeline(&self.background_pipeline);
            pass.draw(0..3, 0..1);
            let behind = self.references.visible(false);
            if behind && settings.floor.is_some() {
                pass.set_pipeline(&self.floor_pipeline);
                pass.draw(0..6, 0..1);
            }
            self.references.draw(&mut pass, false);
            pass.set_bind_group(0, &self.bind_group, &[]);
            self.draw_meshes(&mut pass, opaque(), mesh_pipelines, Some(uv_pipeline));
            if draw_sdf && let Some(sdf) = &self.sdf_preview {
                sdf.draw(&mut pass, interactive_sdf);
            }
            if !behind && settings.floor.is_some() {
                // After the pieces, so the model hides the grid behind it.
                pass.set_pipeline(&self.floor_pipeline);
                pass.draw(0..6, 0..1);
            }
            self.splats.draw(&mut pass);
            pass.set_bind_group(0, &self.bind_group, &[]);
            self.draw_wires(&mut pass, opaque(), all_wires);
        }
        if draw_ao {
            // 2. Ambient obscurance (skipped when switched off).
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy ambient occlusion pass"),
                color_attachments: &[attachment(&t.ao, wgpu::LoadOp::Clear(wgpu::Color::WHITE))],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            pass.set_pipeline(&self.ao_pipeline);
            pass.set_bind_group(0, &t.ao_group, &[]);
            pass.draw(0..3, 0..1);
        }
        if offscreen {
            // 3. Blur + cavity + composite into the window.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy composite pass"),
                color_attachments: &[attachment(target, output_load)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, if draw_ao { &t.composite_group } else { &t.ao_group }, &[]);
            pass.draw(0..3, 0..1);
        }
        if draw_glass {
            let glass_pipelines = [&self.glass_pipeline, &self.glass_pipeline_instanced];
            let draw_fronts =
                |encoder: &mut wgpu::CommandEncoder, batch: &[DrawItem], back: Option<&GlassBackTargets>| {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("oxy glass"),
                        color_attachments: &[attachment(target, wgpu::LoadOp::Load)],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: if draw_xray || draw_back_faces || draw_modeling {
                                    wgpu::StoreOp::Store
                                } else {
                                    wgpu::StoreOp::Discard
                                },
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
                    pass.set_bind_group(0, &self.bind_group, &[]);
                    pass.set_bind_group(2, back.map_or(&t.ao_group, |back| &back.group), &[]);
                    self.draw_meshes(
                        &mut pass,
                        batch.iter().filter(|item| back.is_some() || simple_glass(item)),
                        glass_pipelines,
                        None,
                    );
                };
            if items.iter().any(simple_glass) {
                draw_fronts(encoder, items, None);
            }
            if let Some(back) = &t.glass_back {
                let pipeline = if back.has_normals { &self.glass_exit_pipeline } else { &self.glass_back_pipeline };
                for item in items.iter().filter(|item| refractive(item) && back_faces(item)) {
                    {
                        // Keep this item's backfaces separate from all other glass pieces.
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("oxy glass backfaces"),
                            color_attachments: &[attachment(&back.surfaces, transparent)],
                            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                                view: &back.depth_test,
                                depth_ops: Some(wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(1.0),
                                    store: wgpu::StoreOp::Discard,
                                }),
                                stencil_ops: None,
                            }),
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
                        pass.set_bind_group(0, &self.bind_group, &[]);
                        self.draw_meshes(&mut pass, std::iter::once(item), [pipeline; 2], None);
                    }
                    draw_fronts(encoder, std::slice::from_ref(item), Some(back));
                }
            }
        }
        let draw_translucent = |encoder: &mut wgpu::CommandEncoder,
                                include: &dyn Fn(&DrawItem) -> bool,
                                opacity: f64,
                                load,
                                store| {
            // Reuse the scratch targets and composite just the nearest surface.
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("oxy translucent surfaces"),
                    color_attachments: &[attachment(&t.color, transparent), attachment(&t.normal_depth, transparent)],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations { load, store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
                pass.set_bind_group(0, &self.bind_group, &[]);
                self.draw_meshes(
                    &mut pass,
                    items.iter().filter(|item| include(item)),
                    mesh_pipelines,
                    Some(uv_pipeline),
                );
                self.draw_wires(&mut pass, items.iter().filter(|item| include(item)), all_wires);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy translucent composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            pass.set_pipeline(&self.xray_pipeline);
            pass.set_bind_group(0, &t.ao_group, &[]);
            pass.set_blend_constant(wgpu::Color { r: opacity, g: opacity, b: opacity, a: opacity });
            pass.draw(0..3, 0..1);
        };
        if draw_xray {
            draw_translucent(
                encoder,
                &ghosted,
                opacity,
                wgpu::LoadOp::Load,
                if draw_modeling { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
            );
        }
        if draw_modeling {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy modeling edges"),
                color_attachments: &[attachment(target, wgpu::LoadOp::Load)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            pass.set_bind_group(0, &self.bind_group, &[]);
            self.modeling.draw(&mut pass);
        }
        if items.iter().any(operand) {
            // The selected cutter needs to be visible even inside the Boolean result.
            draw_translucent(encoder, &operand, 0.3, wgpu::LoadOp::Clear(1.0), wgpu::StoreOp::Discard);
        }
        if let Some(aa) = &t.antialias {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxy viewport anti-aliasing"),
                color_attachments: &[attachment(output, final_load)],
                ..Default::default()
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            pass.set_pipeline(&self.antialias_pipeline);
            pass.set_bind_group(0, &aa.group, &[]);
            pass.draw(0..3, 0..1);
        }
        if self.references.visible(true) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("reference overlays"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: output,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    }),
                    attachment(&t.normal_depth, transparent),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, vw, vh, 0.0, 1.0);
            self.references.draw(&mut pass, true);
        }
    }
}

fn viewport_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    matcap: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    shadows: &wgpu::TextureView,
    shadow_sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("oxy viewport bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(matcap) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(shadows) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(shadow_sampler) },
        ],
    })
}

fn rgba(c: [f64; 3]) -> [f32; 4] {
    [c[0] as f32, c[1] as f32, c[2] as f32, 1.0]
}

fn upload_wire_pages(
    device: &wgpu::Device,
    mesh: &Mesh,
    pages: &[VertexPage],
    hard: &hard_edges::HardEdges,
) -> Vec<Option<(wgpu::Buffer, u32)>> {
    pages
        .iter()
        .map(|page| {
            let lines = wire_lines_for_page(mesh, page.layout.as_deref().map(|layout| (layout, hard)));
            if lines.is_empty() || lines.len() as u64 * size_of::<[u32; 2]>() as u64 > device.limits().max_buffer_size {
                return None;
            }
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oxy line indices"),
                contents: bytemuck::cast_slice(&lines),
                usage: wgpu::BufferUsages::INDEX,
            });
            Some((buffer, lines.len() as u32 * 2))
        })
        .collect()
}

/// The wireframe's lines: each visible triangle's edges, leaving out quad
/// diagonals and edges inside n-gons so the wireframe shows the polygons.
///
/// Built from the mesh's own corners, not the drawing indices: hard edges
/// point some corners at copies (#265), and the copies aren't in the mesh,
/// so quad diagonals wouldn't be recognised and every quad would show as
/// two triangles (#270). Copies sit where their vertex is, so the lines
/// look the same.
fn wire_lines_for_page(mesh: &Mesh, page: Option<(&PageLayout, &hard_edges::HardEdges)>) -> Vec<[u32; 2]> {
    const OMIT: [u32; 2] = [u32::MAX; 2];
    const PARALLEL_TRIANGLES: usize = 32_768;

    let diagonals = mesh.quad_diagonals_ref();
    let ngon_edges = mesh.ngon_edges();
    let polygons = !diagonals.is_empty() || !ngon_edges.is_empty();
    let faces = page.map_or(0..mesh.triangle_count(), |(layout, _)| layout.faces.clone());
    let triangle_lines = |face: usize| {
        let source = mesh.triangles[face];
        let draw = page.map_or(source, |(layout, hard)| hard.remap(face as u32, source).map(|v| layout.local(v)));
        [[0, 1], [1, 2], [2, 0]].map(|[i, j]| {
            let [u, v] = [source[i], source[j]];
            let edge = [u.min(v), u.max(v)];
            if polygons && (diagonals.contains(&edge) || ngon_edges.contains(&edge)) {
                OMIT
            } else if polygons && u > v {
                [draw[j], draw[i]]
            } else {
                [draw[i], draw[j]]
            }
        })
    };
    if faces.len() >= PARALLEL_TRIANGLES && !mesh.any_hidden() {
        // Indexed collection preserves the draw order and writes each
        // triangle's three slots into one allocation.
        let batches: Vec<_> = faces.into_par_iter().map(triangle_lines).collect();
        let mut lines = batches.into_flattened();
        if polygons {
            lines.retain(|&edge| edge != OMIT);
        }
        return lines;
    }

    faces.filter(|&t| !mesh.hidden()[t]).flat_map(triangle_lines).filter(|&edge| edge != OMIT).collect()
}

impl UvImage {
    fn new(device: &wgpu::Device, size: [u32; 2], srgb: bool) -> Self {
        let image = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oxy texture paint preview"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Self { image, size, source: None }
    }

    fn upload(&mut self, queue: &wgpu::Queue, rgb: &[u8], source: BaseColorSource) {
        let unchanged = match (&self.source, &source) {
            (Some(BaseColorSource::Stored(a)), BaseColorSource::Stored(b)) => std::sync::Arc::ptr_eq(a, b),
            (Some(BaseColorSource::Stroke(a)), BaseColorSource::Stroke(b)) => a == b,
            _ => false,
        };
        if unchanged {
            return;
        }
        let rgba: Vec<u8> = rgb.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
        queue.write_texture(
            self.image.as_image_copy(),
            &rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.size[0] * 4), rows_per_image: None },
            self.image.size(),
        );
        self.source = Some(source);
    }
}

fn uv_image_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    images: &[UvImage; 2],
    params: &wgpu::Buffer,
) -> wgpu::BindGroup {
    let view = images[0].image.create_view(&Default::default());
    let material = images[1].image.create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("oxy texture paint images"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 6, resource: params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&material) },
        ],
    })
}

fn uv_vertices(
    device: &wgpu::Device,
    mesh: &Mesh,
    gpu: &GpuMesh,
    corners: &[[glam::Vec2; 3]],
    islands: Option<&[u32]>,
) -> wgpu::Buffer {
    let vertices = &gpu_vertices(mesh, &gpu.group_lut, &gpu.hard);
    let corner_vertices: Vec<_> = mesh
        .triangles
        .par_iter()
        .zip(mesh.hidden())
        .enumerate()
        .filter(|(_, (_, hidden))| !**hidden)
        .flat_map_iter(|(face, (&triangle, _))| {
            let uv = corners.get(face).copied().unwrap_or_default();
            gpu.hard.remap(face as u32, triangle).into_iter().zip(uv).map(move |(index, uv)| UvVertex {
                vertex: vertices[index as usize],
                uv: uv.to_array(),
                island: islands.map_or(0, |ids| ids[face]),
            })
        })
        .collect();
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("oxy UV preview corners"),
        contents: bytemuck::cast_slice(&corner_vertices),
        usage: wgpu::BufferUsages::VERTEX,
    })
}

fn upload_initial_vertices(
    device: &wgpu::Device,
    mesh: &Mesh,
    lut: &[u32],
    hard: &hard_edges::HardEdges,
) -> wgpu::Buffer {
    let count = hard.vertex_count();
    let buffer = new_vertex_buffer(device, count);
    if count != 0 {
        {
            let mut mapped = buffer.slice(..).get_mapped_range_mut().expect("mapped vertex buffer");
            pack_initial_vertices(mesh, lut, hard, mapped.slice(..));
        }
        buffer.unmap();
    }
    buffer
}

fn new_vertex_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("oxy vertices"),
        size: count as u64 * size_of::<GpuVertex>() as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: count != 0,
    })
}

fn dirty_vertex_runs(mesh: &Mesh, dirty: &[u32]) -> Vec<std::ops::Range<usize>> {
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for &c in dirty {
        let r = mesh.chunks[c as usize].vertices.clone();
        if r.is_empty() {
            continue;
        }
        let (start, end) = (r.start as usize, r.end as usize);
        match runs.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => runs.push(start..end),
        }
    }
    runs
}

fn detach_vertices(device: &wgpu::Device, queue: &wgpu::Queue, current: &mut Arc<wgpu::Buffer>) {
    if Arc::strong_count(current) == 1 {
        return;
    }
    let size = current.size();
    let vertices = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("oxy detached vertices"),
        size,
        usage: current.usage(),
        mapped_at_creation: false,
    });
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("oxy copy shared vertices") });
    encoder.copy_buffer_to_buffer(current, 0, &vertices, 0, size);
    // Submit before queuing dirty writes to the copy.
    queue.submit([encoder.finish()]);
    *current = Arc::new(vertices);
}

fn pack_initial_vertices(
    mesh: &Mesh,
    lut: &[u32],
    hard: &hard_edges::HardEdges,
    mut staging: wgpu::WriteOnly<'_, [u8]>,
) {
    const STRIDE: usize = size_of::<GpuVertex>();
    pack_vertex_run(mesh, 0, lut, staging.slice(..mesh.vertex_count() * STRIDE));
    for (i, fan) in hard.fans.iter().enumerate() {
        let mut packed = vertex(mesh, fan.vertex as usize, lut);
        packed.normal = hard.normal(mesh, i).to_array();
        let start = fan.gpu as usize * STRIDE;
        staging.slice(start..start + STRIDE).copy_from_slice(bytemuck::bytes_of(&packed));
    }
}

fn gpu_vertices(mesh: &Mesh, lut: &[u32], hard: &hard_edges::HardEdges) -> Vec<GpuVertex> {
    let mut vertices: Vec<_> = (0..mesh.vertex_count()).into_par_iter().map(|i| vertex(mesh, i, lut)).collect();
    for (i, fan) in hard.fans.iter().enumerate() {
        let mut vertex = vertices[fan.vertex as usize];
        vertex.normal = hard.normal(mesh, i).to_array();
        if fan.gpu == fan.vertex {
            vertices[fan.vertex as usize] = vertex;
        } else {
            debug_assert_eq!(fan.gpu as usize, vertices.len());
            vertices.push(vertex);
        }
    }
    vertices
}

fn pack_vertex_run(mesh: &Mesh, start: usize, lut: &[u32], staging: wgpu::WriteOnly<'_, [u8]>) {
    const STRIDE: usize = size_of::<GpuVertex>();
    const VERTICES_PER_BATCH: usize = 16 * 1024;
    // Fixed-size write-only slots can be sent to Rayon workers. Only their handles
    // are collected here; the vertices go straight into the mapped upload.
    if staging.len() > 4 * VERTICES_PER_BATCH * STRIDE {
        let (batches, tail) = staging.into_chunks::<{ VERTICES_PER_BATCH * STRIDE }>();
        let batches: Vec<_> = batches.into_iter().collect();
        let tail_start = start + batches.len() * VERTICES_PER_BATCH;
        batches.into_par_iter().enumerate().for_each(|(i, batch)| {
            pack_vertex_run(mesh, start + i * VERTICES_PER_BATCH, lut, batch.into());
        });
        pack_vertex_run(mesh, tail_start, lut, tail);
        return;
    }
    let (slots, remainder) = staging.into_chunks::<STRIDE>();
    debug_assert!(remainder.is_empty());
    for (offset, slot) in slots.into_iter().enumerate() {
        let vertex = vertex(mesh, start + offset, lut);
        slot.write(*bytemuck::bytes_of(&vertex).first_chunk::<STRIDE>().unwrap());
    }
}

fn vertex(mesh: &Mesh, i: usize, lut: &[u32]) -> GpuVertex {
    // When the shader uses primitive_index (exact_face_colors), per-vertex group color
    // is unused, so passing an empty lut completely skips face color calculations.
    let group_color = if lut.is_empty() {
        0
    } else {
        mesh.vertex_triangles(i as u32).first().map_or(0, |t| {
            let g = mesh.groups()[t as usize] as usize;
            if g < lut.len() { lut[g] } else { group_color(mesh.groups()[t as usize]) }
        })
    };
    GpuVertex {
        position: mesh.positions[i].to_array(),
        normal: mesh.normals[i].to_array(),
        mask: mesh.mask[i],
        group_color,
        paint: pack_color(mesh.color[i]),
    }
}

fn pack_color(c: glam::Vec3) -> u32 {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    b(c.x) | (b(c.y) << 8) | (b(c.z) << 16) | (255 << 24)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_vertex_staging_matches_regular_and_split_vertices() {
        let lut = [group_color(0), group_color(1)];
        for (mut mesh, split) in
            [(oxy_mesh::primitives::quad_sphere(110, 1.0), false), (oxy_mesh::primitives::cube(2, 1.0), true)]
        {
            mesh.mask[2] = 0.3;
            mesh.color[2] = glam::Vec3::new(0.2, 0.4, 0.8);
            let mut groups = vec![0; mesh.triangle_count()];
            groups[0] = 1;
            mesh.set_groups(groups);
            let hard = hard_edges::HardEdges::find(&mesh, hard_edges::DEFAULT_SPLIT_ANGLE_DEG);
            assert_eq!(!hard.is_empty(), split);
            let expected = gpu_vertices(&mesh, &lut, &hard);
            let mut staged = vec![0; expected.len() * size_of::<GpuVertex>()];
            pack_initial_vertices(&mesh, &lut, &hard, wgpu::WriteOnly::from_mut(&mut staged));
            assert_eq!(staged, bytemuck::cast_slice(&expected));
        }
    }

    #[test]
    #[ignore = "requires a wgpu adapter with primitive index support"]
    fn exact_face_colors_fit_device_limits_across_multiple_partitions() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        if !adapter.features().contains(wgpu::Features::PRIMITIVE_INDEX) {
            eprintln!("Skipping exact face colors on an adapter without primitive index support");
            return;
        }
        const FACES: usize = 8192;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::PRIMITIVE_INDEX,
            required_limits: wgpu::Limits {
                max_storage_buffer_binding_size: (FACES * size_of::<u32>()) as u64,
                ..adapter.limits()
            },
            ..Default::default()
        }))
        .unwrap();
        let mut renderer = ViewportRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8UnormSrgb);
        let mut mesh = oxy_mesh::primitives::plane(105, 2.0);
        let tri_count = mesh.triangle_count();
        assert!((2 * FACES..3 * FACES).contains(&tri_count));
        mesh.set_groups((0..tri_count).map(|t| (t % 2 + t / FACES) as u32).collect());
        renderer.sync(&device, &queue, 1, &mut mesh, 180.0, false);
        let partition_sizes = |renderer: &ViewportRenderer| {
            renderer.meshes[&1].partitions.iter().map(|p| p.index_count as usize / 3).collect::<Vec<_>>()
        };
        assert_eq!(partition_sizes(&renderer), [FACES, FACES, tri_count - 2 * FACES]);
        mesh.set_hidden((0..tri_count).map(|t| (FACES..2 * FACES).contains(&t)).collect());
        renderer.sync(&device, &queue, 1, &mut mesh, 180.0, false);
        assert_eq!(partition_sizes(&renderer), [FACES, tri_count - 2 * FACES]);
        mesh.set_groups(vec![12; tri_count]);
        renderer.sync(&device, &queue, 1, &mut mesh, 180.0, false);
        assert_eq!(partition_sizes(&renderer), [tri_count - FACES], "a uniform color needs one storage entry");
        mesh.set_hidden(vec![true; tri_count]);
        renderer.sync(&device, &queue, 1, &mut mesh, 180.0, true);
        assert!(partition_sizes(&renderer).is_empty());
        assert!(renderer.meshes[&1].line_indices.iter().all(Option::is_none));
    }

    #[test]
    #[ignore = "requires a wgpu adapter"]
    fn editable_duplicates_share_gpu_buffers_until_edited() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::PRIMITIVE_INDEX,
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .unwrap();
        let mut renderer = ViewportRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8UnormSrgb);
        let mut mesh = oxy_mesh::primitives::cube(2, 1.0);
        mesh.set_groups((0..mesh.triangle_count()).map(|t| (t % 3) as u32).collect());
        let angle = DEFAULT_SPLIT_ANGLE_DEG;
        renderer.sync(&device, &queue, 1, &mut mesh, angle, true);
        #[cfg(feature = "stroke-profile")]
        let initial_profile = renderer.mesh_buffer_profile();
        let original_vertices = Arc::clone(&renderer.meshes[&1].vertices[0].buffer);
        let mut copy = mesh.clone_for_viewport();
        renderer.sync(&device, &queue, 1, &mut mesh, angle, true);
        assert_eq!(renderer.sync(&device, &queue, 2, &mut copy, angle, true), 0);

        let source = &renderer.meshes[&1];
        let duplicate = &renderer.meshes[&2];
        assert!(Arc::ptr_eq(&source.vertices[0].buffer, &original_vertices));
        drop(original_vertices);
        assert!(Arc::ptr_eq(&source.vertices[0].buffer, &duplicate.vertices[0].buffer));
        assert!(!source.hard.is_empty(), "the test needs split vertices");
        assert!(Arc::ptr_eq(&source.hard, &duplicate.hard));
        assert_eq!(source.partitions[0].indices, duplicate.partitions[0].indices);
        assert_eq!(source.partitions[0].face_colors, duplicate.partitions[0].face_colors);
        assert_eq!(source.line_indices, duplicate.line_indices);
        assert_ne!(source.piece_uniforms, duplicate.piece_uniforms);
        assert_ne!(source.partitions[0].bind_group, duplicate.partitions[0].bind_group);

        #[cfg(feature = "stroke-profile")]
        {
            let profile = renderer.mesh_buffer_profile();
            assert_eq!(profile.meshes, 2);
            assert_eq!(profile.bytes - initial_profile.bytes, duplicate.piece_uniforms.size());
            assert_eq!(profile.largest, initial_profile.largest);
        }

        // Sculpt and paint the duplicate, then read both allocations after
        // the GPU copy and the dirty uploads have completed.
        copy.positions[0] += glam::Vec3::new(0.1, 0.0, 0.2);
        copy.mask[0] = 0.35;
        copy.color[0] = glam::Vec3::new(0.7, 0.1, 0.3);
        copy.update_after_move(&[0]);
        renderer.sync(&device, &queue, 2, &mut copy, angle, true);
        let source = &renderer.meshes[&1];
        let duplicate = &renderer.meshes[&2];
        assert!(!Arc::ptr_eq(&source.vertices[0].buffer, &duplicate.vertices[0].buffer));
        assert_eq!(source.partitions[0].indices, duplicate.partitions[0].indices);
        assert_eq!(source.partitions[0].face_colors, duplicate.partitions[0].face_colors);

        let size = source.vertices[0].buffer.size();
        #[cfg(feature = "stroke-profile")]
        assert_eq!(
            renderer.mesh_buffer_profile().bytes - initial_profile.bytes,
            size + duplicate.piece_uniforms.size()
        );
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read both duplicate buffers"),
            size: size * 2,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&source.vertices[0].buffer, 0, &readback, 0, size);
        encoder.copy_buffer_to_buffer(&duplicate.vertices[0].buffer, 0, &readback, size, size);
        queue.submit([encoder.finish()]);
        let (send, receive) = std::sync::mpsc::channel();
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| send.send(result).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        receive.recv().unwrap().unwrap();
        {
            let mapped = slice.get_mapped_range().unwrap();
            let expect_source = gpu_vertices(&mesh, &source.group_lut, &source.hard);
            let expect_copy = gpu_vertices(&copy, &duplicate.group_lut, &duplicate.hard);
            assert_eq!(&mapped[..size as usize], bytemuck::cast_slice::<_, u8>(&expect_source));
            assert_eq!(&mapped[size as usize..], bytemuck::cast_slice::<_, u8>(&expect_copy));
        }
        readback.unmap();

        let old_faces = source.partitions[0].indices.clone();
        copy.set_hidden((0..copy.triangle_count()).map(|t| t == 0).collect());
        renderer.sync(&device, &queue, 2, &mut copy, angle, true);
        assert_eq!(renderer.meshes[&1].partitions[0].indices, old_faces);
        assert_ne!(renderer.meshes[&2].partitions[0].indices, old_faces);

        // A hidden original may sync after its new visible copy. It can
        // adopt that copy's allocation without losing its own identity.
        mesh.mark_all_dirty();
        renderer.sync(&device, &queue, 1, &mut mesh, angle, false);
        let superseded = Arc::clone(&renderer.meshes[&1].vertices[0].buffer);
        let mut another_copy = mesh.clone_for_viewport();
        renderer.sync(&device, &queue, 3, &mut another_copy, angle, false);
        renderer.sync(&device, &queue, 1, &mut mesh, angle, false);
        assert!(Arc::ptr_eq(&renderer.meshes[&1].vertices[0].buffer, &renderer.meshes[&3].vertices[0].buffer));
        assert!(!Arc::ptr_eq(&superseded, &renderer.meshes[&3].vertices[0].buffer));
        renderer.retain(|id| id != 1);
        assert_eq!(renderer.meshes[&3].vertices[0].buffer.size(), size);

        // Measure the resident vertex and triangle index allocations on a dense sphere.
        let mut dense = oxy_mesh::primitives::icosphere(8, 1.0);
        renderer.sync(&device, &queue, 10, &mut dense, 180.0, false);
        let mut dense_copy = dense.clone_for_viewport();
        renderer.sync(&device, &queue, 10, &mut dense, 180.0, false);
        assert_eq!(renderer.sync(&device, &queue, 11, &mut dense_copy, 180.0, false), 0);
        let source = &renderer.meshes[&10];
        let duplicate = &renderer.meshes[&11];
        assert!(Arc::ptr_eq(&source.vertices[0].buffer, &duplicate.vertices[0].buffer));
        assert_eq!(source.partitions.len(), duplicate.partitions.len());
        assert!(source.partitions.iter().zip(&duplicate.partitions).all(|(a, b)| a.indices == b.indices));
        let vertices = source.vertices[0].buffer.size();
        let indices: u64 = source.partitions.iter().map(|part| part.indices.size()).sum();
        println!(
            "{} triangles: shared {} bytes of vertex buffers and {} bytes of index buffers",
            dense.triangle_count(),
            vertices,
            indices,
        );
    }

    #[test]
    fn dirty_vertex_staging_matches_regular_vertex_bytes() {
        let mut mesh = oxy_mesh::primitives::quad_sphere(32, 1.0);
        mesh.mask[8] = 0.35;
        mesh.color[8] = glam::Vec3::new(0.21, 0.42, 0.84);
        mesh.set_groups(vec![1; mesh.triangle_count()]);
        let lut = [0, group_color(1)];
        let start = 5;
        for count in [20, 4096] {
            let mut staging = vec![0; count * std::mem::size_of::<GpuVertex>()];
            pack_vertex_run(&mesh, start, &lut, wgpu::WriteOnly::from_mut(staging.as_mut_slice()));
            let expected: Vec<_> = (start..start + count).map(|i| vertex(&mesh, i, &lut)).collect();
            assert_eq!(staging, bytemuck::cast_slice::<_, u8>(&expected));
        }
    }

    fn validate(name: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    }

    #[test]
    fn snapped_orthographic_grids_sit_behind_the_bounds() {
        let min = [-2.0, -3.0, -4.0];
        let max = [3.0, 4.0, 5.0];
        for (axis, plane) in [(0, 3.0), (1, 1.0), (2, 2.0)] {
            let mut forward = glam::Vec3::ZERO;
            forward[axis] = 1.0;
            let far = FloorGrid::orthographic(min, max, forward).unwrap();
            let near = FloorGrid::orthographic(min, max, -forward).unwrap();
            assert_eq!(far.plane, plane);
            assert!(far.height > max[axis]);
            assert!(near.height < min[axis]);
        }
    }

    #[test]
    fn floor_grid_sits_under_the_model_and_follows_its_size() {
        let f = FloorGrid::fit([-1.0, -0.5, -1.0], [1.0, 1.5, 1.0]).unwrap();
        assert!(f.height < -0.5 && f.height > -0.52, "just under the bottom: {f:?}");
        assert_eq!(f.center, [0.0, 0.0]);
        assert!((0.1..=0.25).contains(&f.cell), "about 10-20 cells across: {f:?}");
        assert!(f.radius >= 5.0);
        // Ten times bigger: ten times bigger cells, and it moves down with the model.
        let g = FloorGrid::fit([-10.0, -20.0, -10.0], [10.0, 0.0, 10.0]).unwrap();
        assert!((g.cell / f.cell - 10.0).abs() < 1e-3, "{g:?}");
        assert!(g.height < -20.0);
        // Moving the model sideways a little doesn't slide the grid lines.
        let h = FloorGrid::fit([-0.9, -0.5, -1.0], [1.1, 1.5, 1.0]).unwrap();
        assert_eq!(h.center, f.center);
        // Nothing to fit: no grid.
        assert!(FloorGrid::fit([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]).is_none());
    }

    #[test]
    fn the_wireframe_shows_a_low_poly_box_as_quads_even_with_hard_edges() {
        // #270: a box has hard edges at every corner (copies in the drawing
        // indices), but its wireframe is still 12 edges, no diagonals.
        let cube = oxy_mesh::primitives::cube(1, 1.0);
        assert!(cube.quad_count() > 0);
        let lines = wire_lines_for_page(&cube, None);
        let mut unique: Vec<[u32; 2]> = lines.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 12, "{unique:?}");
        // Every line is between the mesh's own vertices.
        assert!(lines.iter().flatten().all(|&v| (v as usize) < cube.positions.len()));
    }

    #[test]
    fn dense_wireframe_keeps_edge_order_and_skips_inner_and_hidden_edges() {
        let mut mesh = oxy_mesh::primitives::quad_sphere(56, 1.0);
        let extra_inner_edge = wire_lines_for_page(&mesh, None)[0];
        mesh.set_ngon_edges([extra_inner_edge].into_iter().collect());
        let expected = |mesh: &Mesh| {
            mesh.triangles
                .iter()
                .zip(mesh.hidden())
                .filter(|&(_, &hidden)| !hidden)
                .flat_map(|(&[a, b, c], _)| [[a, b], [b, c], [c, a]])
                .map(|[u, v]| [u.min(v), u.max(v)])
                .filter(|&edge| !mesh.is_inner_edge(edge))
                .collect::<Vec<_>>()
        };
        let lines = wire_lines_for_page(&mesh, None);
        assert_eq!(lines, expected(&mesh));
        assert!(!lines.contains(&extra_inner_edge));

        let mut hidden = vec![false; mesh.triangle_count()];
        hidden[0] = true;
        mesh.set_hidden(hidden);
        let visible = wire_lines_for_page(&mesh, None);
        assert_eq!(visible, expected(&mesh));
        assert!(visible.len() < lines.len());

        mesh.set_hidden(vec![true; mesh.triangle_count()]);
        assert!(wire_lines_for_page(&mesh, None).is_empty());
    }

    #[test]
    fn shaders_are_valid_wgsl() {
        // Both variants of the viewport shader: with exact per-face colors and without.
        let src = include_str!("shader.wgsl");
        validate("shader.wgsl", src);
        validate("shader.wgsl (primitive_index)", &src.replace("//PRIM ", ""));
        validate("sdf_preview.wgsl", sdf_preview::SHADER);
        validate("shading.wgsl", include_str!("shading.wgsl"));
        validate("wireframe.wgsl", include_str!("wireframe.wgsl"));
        validate("shadow.wgsl", include_str!("shadow.wgsl"));
        validate("reference.wgsl", include_str!("reference.wgsl"));
    }

    #[test]
    fn uniform_layouts_match_wgsl() {
        // std140-style sizes the shaders expect (vec4/mat4 aligned).
        assert_eq!(std::mem::size_of::<Uniforms>(), 2 * 64 + 7 * 16 + std::mem::size_of::<lighting::GpuLighting>());
        // GpuLighting: 5 vec4, 4 lights of 5 vec4, 4 mat4.
        assert_eq!(std::mem::size_of::<lighting::GpuLighting>(), 5 * 16 + 4 * 80 + 4 * 64);
        assert_eq!(std::mem::size_of::<PostUniforms>(), 3 * 16);
    }

    #[test]
    fn untinted_preview_uses_material_shading_and_stays_out_of_xray() {
        let preview = DrawItem {
            id: 10,
            active: true,
            kind: DrawKind::TintedPreview,
            material: 0,
            instances: None,
            wireframe: true,
            color_map: false,
            fur_colors: None,
            glass: None,
        };
        let untinted = DrawItem { id: 11, kind: DrawKind::MaterialPreview, ..preview };
        assert_eq!(preview.shading_code(true), 2.0);
        assert_eq!(untinted.shading_code(true), 1.0);
        assert!(!XrayScope::AllVisible.includes(&untinted));
        assert!(!XrayScope::AllVisible.includes(&preview));
    }

    #[test]
    fn background_reset_restores_the_gradient_without_touching_shading() {
        let mut s = ViewSettings {
            background_style: BackgroundStyle::Flat,
            background: [0.2, 0.3, 0.4],
            background_center: [0.8, 0.7, 0.6],
            flat_shading: true,
            ambient_occlusion: 0.1,
            ..Default::default()
        };
        s.reset_background();
        let d = ViewSettings::default();
        assert_eq!(s.background_style, BackgroundStyle::Gradient);
        assert_eq!(s.background, d.background);
        assert_eq!(s.background_center, d.background_center);
        assert!(s.flat_shading);
        assert_eq!(s.ambient_occlusion, 0.1);
        assert_eq!(BackgroundStyle::from_key("flat"), Some(BackgroundStyle::Flat));
        assert_eq!(BackgroundStyle::from_key("nope"), None);
    }

    #[test]
    fn default_viewport_background_is_neutral() {
        let v = ViewSettings::default();
        assert_eq!(v.wireframe_color, [0.10, 0.12, 0.16]);
        for (name, c) in [("edge", v.background), ("center", v.background_center)] {
            assert!((c[0] - c[1]).abs() < 1e-9 && (c[1] - c[2]).abs() < 1e-9, "{name} background is tinted: {c:?}");
        }
        assert!(v.background_center[0] > v.background[0], "the gradient still lightens toward the center");
    }

    #[test]
    fn group_colors_are_distinct_and_opaque() {
        let colors: Vec<u32> = (0..12).map(group_color).collect();
        for (i, a) in colors.iter().enumerate() {
            assert_eq!(a >> 24, 0xff);
            for b in &colors[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn max_wireframe_triangles_constant_and_safety_limit() {
        assert_eq!(MAX_WIREFRAME_TRIANGLES, 10_000_000);
        // At 10M triangles, 6 indices per triangle as u32 is 240 MB,
        // well within standard 2.0 GB GPU max_buffer_size and 4.0 GB u32::MAX.
        let max_wire_bytes = MAX_WIREFRAME_TRIANGLES as u64 * 6 * 4;
        assert!(max_wire_bytes < 2_000_000_000);
    }

    #[test]
    fn partition_triangles_bounds() {
        assert_eq!(PARTITION_TRIANGLES, 1_048_576);
        // Each partition's index buffer size:
        let part_index_bytes = PARTITION_TRIANGLES as u64 * 3 * 4;
        assert_eq!(part_index_bytes, 12_582_912); // ~12 MB
        assert!(part_index_bytes < 32 * 1024 * 1024);

        // Face colors use their own bounded buffer in each partition.
        let part_face_bytes = PARTITION_TRIANGLES as u64 * 4;
        assert_eq!(part_face_bytes, 4_194_304); // 4 MB
        assert!(part_face_bytes < 128 * 1024 * 1024); // well within 128 MB max_storage_buffer_binding_size
    }
}
