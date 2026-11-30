# RFC 0066 — Path-traced presentation

- **Status:** OxyBrush Beta implements saved cameras, opaque metallic-roughness rendering, viewport light rigs, CPU and GPU previews, UV texture maps, glass transmission, and PNG and Radiance HDR export. GPU previews cover opaque surfaces without UV maps. Denoising, fur, and glTF render-material interchange remain follow-up work.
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

Camera view starts locked. Enable **Move camera** to orbit, pan, or zoom
the saved shot with viewport gestures. Each drag is one Undo step.
**Frame piece**, **Match viewport**, and the camera position fields also
adjust the shot. Press **Esc** or choose **Back to sculpt view** to return to
the previous sculpt view. Focus picking uses the displayed frame. Preview
applies the saved aperture and exposure.

Set the lens focal length or orthographic size and frame the subject with
the existing navigation gestures. Enter a focus distance or use **Pick focus**
on the sculpt. Show the picked point and highlight the focus distance in
camera view. Enable **Depth of field** and adjust the aperture f-number.
Adjust **Exposure** in stops. The shot can use a shallow focus and a brighter
exposure independently.

In **Materials → Render** or the **Render material** section in Presentation,
set the active piece's base color, roughness, metallic, and emission.
**UV textures** accepts PNG or JPEG base color and metallic-roughness maps
up to 2048 pixels per side. Green controls roughness and blue controls
metallic. The maps multiply the corresponding material settings. Select
**Use viewport glass** on a piece with a Clear Glass or Frosted Glass
material to render its transmission and tint.

**Render lights** selects the neutral **Studio** environment or the current
**Viewport** rig. Camera-relative lights follow the saved shot. The source
choice saves with the camera, and the viewport rig uses the existing
lighting settings. **Preview device** chooses CPU or GPU. The GPU path
renders opaque scenes without texture maps in short compute tiles. Scenes
with glass or UV maps use the CPU, as do scenes that exceed adapter limits.

**Render preview** uses 32 samples per pixel and scales the saved frame to
at most 512 pixels on its longest side. **Save preview PNG…** exports that
result. Exposure can update the existing film. Camera, geometry, light, or
material edits clear the preview so a new render can use the new state.
The snapshot supports up to one million input vertices and triangles
including expanded visible instances. Fur is omitted.

Choose PNG or Radiance HDR before **Render image**. The full-size CPU
renderer uses the camera's exact output dimensions, up to 16 megapixels
(4096 × 4096), and 1–256 samples per pixel. HDR applies shot exposure and
preserves linear values above white. PNG tone maps to sRGB. The UI reports
completed rows and supports cancellation. An image uses the immutable
snapshot captured at launch and belongs to its originating project through
subsequent edits and tab switches until cleared or the project closes.
**Export viewport PNG…** renders the selected camera straight into its saved
output dimensions with the real-time viewport materials and lighting. It uses
the clean Camera view and saves up to 16 megapixels. The File menu’s
**Export screenshot** captures the on-screen viewport or window.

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

The opaque surface uses the glTF metallic-roughness model with a Lambertian
diffuse lobe and visible-normal GGX sampling for specular reflection. Pieces
start with a neutral rough dielectric. The tracer samples base color in
linear space, multiplies it by vertex paint when enabled, and reads optional
base color and metallic-roughness maps through each face's saved UVs.
Emissive geometry contributes to surfaces reached by scattered rays.
Viewport matcaps stay in the separate `MATL` field.

The render snapshot captures visible faces at each piece's active level
and expands visible surface instances with their source piece's material.
Sun, point, spot, and disk area lights use the existing rig's positions,
aim, and colors. A shadow ray checks visibility to each sampled light.
The tracer weights area and environment samples against BSDF samples
with multiple importance sampling. Grid, cursor, mask, X-ray,
and references remain viewport aids.

The CPU transmission path uses Fresnel reflection and refraction, rough
microfacet normals, and distance-dependent tint inside closed glass.
The viewport's **Exit refraction** setting selects a closed glass volume.
With it off, transmission treats the surface as a thin sheet. Transparent
shadows and caustics from direct-light sampling remain follow-ups.

## 4. Delivery

| Phase | Beta implementation |
|---|---|
| 1. Cameras | Named cameras, raster gate, lenses, focus picking, Undo, and optional movement with viewport gestures. |
| 2. First render | CPU tracer with a triangle BVH. Metallic-roughness surfaces, viewport lights, environment importance sampling, vertex paint, surface instances, and PNG output. |
| 3. GPU preview | Opt-in wgpu preview of the opaque untextured tracer. Uses the same scene snapshot and BVH, with tiled compute work and bounded preview memory. The CPU handles unsupported scenes or adapter limits. |
| 4. Material expansion | CPU clear and frosted glass, thickness tint, UV base color and metallic-roughness maps, and Radiance HDR output. |

The worker uses a cancellable snapshot keyed to the project, camera, and
render inputs. Changing the scene discards stale preview results. A final
render keeps the snapshot captured at launch. Closing its project cancels
the worker and releases its resources. Older readers keep the camera and
sculpt data when they skip optional `PLIT`, `PMAT`, and `PTEX` sections.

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
- [Eric Heitz, Sampling the GGX Distribution of Visible Normals](https://jcgt.org/published/0007/04/01/)
- [Physically Based Rendering, fourth edition, Dielectric BSDF](https://pbr-book.org/4ed/Reflection_Models/Dielectric_BSDF)
- [Khronos KHR_materials_volume](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_materials_volume)
- [wgpu device limits](https://docs.rs/wgpu/latest/wgpu/struct.Limits.html)
