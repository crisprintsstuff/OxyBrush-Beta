# RFC 0066 — Path-traced presentation

- **Status:** Saved cameras, an opaque CPU preview, and full-size PNG renders are implemented for OxyBrush Beta. Render material and lighting controls remain proposed.
- **Scope:** Saved cameras, framing, focus, depth of field, exposure, and physically based materials for still images
- **Builds on:** [Desktop workspaces](0062-desktop-workspaces.md), [viewport materials](0058-transmissive-materials.md), and [screenshot export](0060-screenshot-export.md)

## 1. Artist workflow

In **Presentation**, choose **Add camera from view** to capture a shot. Name
it, duplicate it for another angle, or switch shots from the camera list.
**Camera view** shows the actual render frame with space outside it dimmed.
Choose an aspect ratio or enter output dimensions. Offer **Frame piece**,
**Match viewport**, and a lock for moving the camera with viewport gestures.
Camera edits support Undo. Leaving camera view returns to the previous sculpt
view. A project can hold several shots of the same sculpture.

The first pass uses a locked camera view. **Frame piece**, **Match
viewport**, and the camera position fields adjust the shot. Press **Esc** or
choose **Back to sculpt view** to return to the sculpt view. Focus picking
uses the displayed frame. Preview applies the saved aperture and exposure.

Set the lens focal length or orthographic size and frame the subject with
the existing navigation gestures. Enter a focus distance or use **Pick focus**
on the sculpt. Show the picked point and highlight the focus distance in
camera view. Enable **Depth of field** and adjust the aperture f-number.
Adjust **Exposure** in stops. The shot can use a shallow focus and a brighter
exposure independently.

In **Materials**, assign a render material to a piece and adjust base color,
roughness, metallic, and emission. Presentation shows a quick raster preview
of the framing. **Render preview** starts progressive path tracing.
**Render image** uses the chosen output dimensions and sample limit, and
offers **Save image** when a result is available. The File menu keeps
**Export screenshot** for capturing the viewport or the entire window.

The first CPU preview traces visible geometry at the active subdivision
levels with diffuse surfaces, vertex paint, a studio environment, and up to
four ray segments per sample. **Render preview** uses 32 samples per pixel
and scales the saved output frame to at most 512 pixels on its longest side.
**Save preview PNG…** exports that result. Exposure can update the existing film.
Camera or mesh edits clear the preview and a new render can be started.
The preview accepts up to one million input vertices and triangles.
Glass renders opaque. Fur and surface instances are omitted.

**Render image** uses the camera's exact output dimensions, up to 16
megapixels (4096 × 4096), and a selectable 1–256 samples per pixel.
The same opaque tracer runs off-thread in scanline batches, accumulating
each pixel locally so large renders need only a full-size RGB buffer.
The UI reports completed rows and offers cancellation and **Save image
PNG…**. The result uses the camera, exposure, and scene captured at
launch. It stays with the originating project through edits and tab
switches until cleared or the project closes.

## 2. Camera and film

- Store each camera's stable ID, name, pose including roll, projection, lens
  or orthographic scale, output dimensions, exposure, and focus settings in
  the project. Use a distinct camera model alongside the orbit camera in
  `oxy-render::camera`. Switching project tabs restores that project's shot.
- Start with a 36 × 24 mm sensor for perspective framing. Fit the largest
  centered rectangle of the output aspect ratio inside that sensor. Preview
  and render use the same gate and aspect calculation, including portrait
  and square output. When matching a view, derive the lens from the vertical
  field of view at the chosen gate. Changing focal length keeps the camera
  position fixed. Orthographic framing uses a world-space vertical span.
- Use a pinhole by default. With depth of field on, sample a disk at the
  camera with radius `focal_length_mm / (2 * f_number * scene_unit_mm)`
  in scene units. Aim the ray at its original intersection with the focus
  plane. Focus distance measures depth along the camera's forward axis.
  Initialize the saved render scale from the current units preference.
  Orthographic shots stay sharp in the first implementation.
- Accumulate linear radiance. Multiply the resolved film by `2^exposure`
  before applying the same tone map and sRGB encoding for preview and export.
  An exposure-only edit can redisplay the existing samples. Aperture, camera
  pose, and focus edits start new samples. Keep viewport lighting exposure
  separate from the shot exposure.

## 3. Materials and scene

Use the glTF metallic-roughness model for opaque materials. Sample a diffuse
lobe plus GGX specular with an energy-aware mix. Start with a neutral rough
dielectric for pieces without a render material. Multiply the base color by
interpolated vertex paint in linear space when enabled. Keep the viewport's
matcap assignments in their existing `MATL` fields. A matcap has baked
lighting, so the render material needs its own controls. UV textures and
glTF material interchange can share the same parameter conventions later.

Capture an immutable render snapshot of visible pieces, their own active
subdivision levels, visible faces, normals, vertex paint, and supported
instances. Reuse the scene light positions, colors, and sizes. Translate their
intensities to the tracer's light conventions and add a neutral environment
as a starting point. Mask, wireframe, X-ray, grid, references, and cursor
are viewport aids. The first render uses opaque surfaces. It shows a notice
when a glass piece uses its opaque render material or a fur coat is omitted.
A later
transmission pass can use IOR, surface roughness, and ray-traced path length
through closed glass for absorption, with thin-walled transmission for open
sheets. Strand fur follows separately.

## 4. Delivery

| Phase | Deliverable |
|---|---|
| 1. Cameras | Saved cameras and per-shot controls in Presentation. Match viewport, framing, focus picking, and a raster render gate. Moving the camera with unlocked viewport gestures is follow-up work. |
| 2. First render | Local CPU reference tracer with a triangle BVH, progressive tiles, area lights and environment lighting. Include direct light sampling, multiple importance sampling with scattering samples, indirect bounces, thin-lens rays, exposure, and opaque per-piece PBR materials. Export PNG through the existing image encoder and safe file-writing path. |
| 3. Interactive preview | Port the validated tracer to portable wgpu compute. Check the adapter's buffer and texture limits, use tiled work and bounded accumulation storage, and retain the CPU path for smaller renders. Measure build time, preview latency, and peak memory on representative sculpts. |
| 4. Material expansion | Add clear and frosted transmission, thickness absorption, texture channels and HDR image output. Evaluate fur integration and denoising after the opaque and glass fixtures pass. |

Build and trace away from the interaction thread. Preview work uses a
cancellable snapshot keyed to the project, camera, and scene revision.
Changing the scene discards stale preview results. An explicit final render
uses the snapshot captured at launch. Pause preview when leaving Presentation
or sculpting. Report progress and memory limits, and release the render
resources on cancel or project close. Keep this optional rendering path out
of the brush engine and backwards-compatible with the existing raster mode.

Store camera and render material data in optional, versioned `.oxb` sections.
Old projects start with a camera created on demand and the neutral render
material. Older readers can open the sculpt while skipping the render data.

## 5. Acceptance

- Save two cameras with different lenses and aspect ratios. Reopen the
  project and verify their framing and settings match. Edit a shot, then
  return to the previous sculpt view.
- Compare saved output to the preview frame at square, landscape, and
  portrait aspect ratios. Verify focus picking on near and far objects, and
  aperture-dependent blur outside the focus plane.
- Verify +1 stop doubles linear film brightness before tone mapping. Render
  a diffuse, a rough metal, and a painted object under the same area light.
  Check reflected color, soft shadows, and indirect light in a small box
  scene with a fixed seed.
- Cancel a render, switch project tabs, and close a project during a render.
  Verify stale work cannot attach to another shot or overwrite an image.
  Record sculpt latency with preview off and while switching between preview
  and sculpting, including a dense multiresolution project.

## References

- [Physically Based Rendering, fourth edition, Projective Camera Models](https://pbr-book.org/4ed/Cameras_and_Film/Projective_Camera_Models)
- [Physically Based Rendering, fourth edition, A Simple Path Tracer](https://pbr-book.org/4ed/Light_Transport_I_Surface_Reflection/A_Simple_Path_Tracer)
- [Physically Based Rendering, fourth edition, A Better Path Tracer](https://pbr-book.org/4ed/Light_Transport_I_Surface_Reflection/A_Better_Path_Tracer)
- [Khronos glTF 2.0, Metallic-Roughness Material](https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html#metallic-roughness-material)
- [Khronos KHR_materials_volume](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_materials_volume)
- [wgpu device limits](https://docs.rs/wgpu/latest/wgpu/struct.Limits.html)
