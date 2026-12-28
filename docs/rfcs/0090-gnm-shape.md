# 0090 — Local Google GNM Shape templates

Beta [#461](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/461) requests Google GNM integration.
Start with a sculptable base mesh through the ordinary file workflow.
The user supplies a local [GNM v4.0 archive](https://huggingface.co/google/gnm-v4/tree/main/v4_0)
for Head, OpenXR Head or Body. No weights ship with OxyBrush. No Python,
network access, image processing or model runtime is needed.

## Import

Use File → Open or File → Import mesh as piece to add a piece to
the scene. Drag and drop uses the same mesh reader. Read the template
in metres, Y up, before OxyBrush's usual scene fitting. Keep indexed
vertices separate and preserve authored quad diagonals and corner UVs.
Map the seven [GNM UV regions](https://github.com/google/GNM/blob/main/gnm/shape/gnm_udim.py)
to face groups 1–7 and UDIM tiles 1001–1007 in order. These are skin,
left eye interior and exterior, right eye interior and exterior, teeth
and gums, and tongue. This keeps separate regions from stacking on
the skin. View the complete layout with Fit UVs. Painting workflows
that require a single tile still require packing first.

### Open boundaries

**Inspect import** reports open edges on the source templates. Both head
variants have 298 boundary edges. Body has 188. Preserve these boundaries
so the artist can decide how to close them when a watertight mesh is
needed for printing.

## Scope and safety

Read only bounded numeric arrays and fixed Unicode metadata from the
archive on a worker. Reject unrelated NPZ files, malformed geometry,
unknown variants and ambiguous region assignments. Never execute Python,
deserialize objects, extract paths to disk or inflate rig and basis arrays.
The result is an ordinary mesh. Saving an .oxb stores the sculpt and UVs
independently of the original file and requires no format change.
Posing, textures and photo fitting
remain outside this import. An OpenXR Head imports in its neutral state.

## Verification

The two-card test file is synthetic. Run `python3 crates/oxy-io/tests/data/gnm_card.py`
with NumPy to regenerate it. To exercise the original files, put the three
downloads in one folder with their original names and run the following.

```sh
OXY_GNM_DIR=/path/to/v4_0 cargo test --locked -p oxy-app --bin oxybrush gnm_ -- --ignored --nocapture
```

The importer accepts the published v4.0 NumPy 1.0 header layout, little-endian
32-bit floats and indices, and fixed-width Unicode metadata. It reads up to
65,536 vertices, 65,536 quads and 128 group rows from files up to 128 MiB.
Arbitrary NPZ files and repackaged models with other encodings are unsupported.

## Adjustable template before sculpting

Keep Open, Import and drag-and-drop lightweight. **Pieces → Add → GNM shape…**
opens an explicit, document-local preview. Read the two linear bases and
coefficient names from the selected archive on a worker. Follow Google's
[bind-pose evaluator](https://github.com/google/GNM/blob/main/gnm/shape/gnm_common.py).
Start with the neutral template and sum the weighted displacement vectors in
file order, matching each source vertex to its sculpt mesh index.

Offer searchable Identity and Expression tabs with a way to see only
edited controls. Keep the trained component names. Numbered components
do not imply specific facial actions. The Head and Body coefficients
range from −3 to 3, except skeletal scales which use three times each
column norm of the skeletal PCA mapping in either direction. OpenXR
expressions use 0 to 1. Reset individual controls or the entire draft.

Use the viewport to inspect changes. Add the preview beside existing
geometry, or at the original coordinates in an empty scene. Keep the
latest requested values while one evaluation runs. Apply is available
only when the displayed mesh matches the sliders. Apply inserts that
mesh in one undo step. Cancel drops the draft. Only the applied mesh and its compact controls
are saved. No rigging, fitting or automatic source link.

| Google v4.0 template | Identity | Expression |
|---|---:|---:|
| Head | 253 | 383 |
| OpenXR Head | 126 | 68 |
| Body | 352 | 383 |

The adjustable path accepts up to 40,000 vertices and 384 channels per
basis. Read one displacement row at a time and retain only nonzero vectors.
The draft keeps these vectors in memory until Apply, Cancel or tab close.
An ordinary import can still open the neutral mesh when the optional
deformation data is missing or invalid.

## Reopening an applied shape

Pieces → Edit GNM shape… requests the original local NPZ for the active
piece. Check its SHA-256 fingerprint before loading the bases. Never
record a file path or open an external file on project load. The saved
mesh remains usable without the archive. Ordinary neutral imports and
older pieces without controls remain ordinary meshes.

Store the optional per-piece GNMR v1 section alongside the applied mesh.
Use a version byte, 32 archive digest bytes, XYZ translation and one to
768 coefficients in archive order, all numbers little-endian f32. The
section length defines the count. Validate the exact count and native
ranges against the matching archive. Ignore a damaged optional section
without losing the sculpt. Keep the existing VMAP vertex correspondence
through file reordering.

Regenerate the last applied positions and compare them with the current
piece through that map. Update a matching piece in place, keeping its
identity and surface attributes, with one undo step for positions and
controls together. When geometry has changed or dependent edits prevent
safe replacement, offer the saved controls as a new piece beside the
scene. Recheck the target before committing.

## Head and eye pose

Pose is available on Head and OpenXR Head with a four-joint rig. Body
uses the separate skeleton described below. Keep joint and
vertex deformation in the same worker evaluation. The Pose tab controls
neck, head and gaze with angles in degrees. Link gaze starts on. Turning
it on again copies the left eye to the right. Reset pose preserves
identity and expression. Apply uses only the last matching preview.

Use the archive's world-aligned local rotations in Y-X-Z order. Compute
identity-dependent bind pivots, accumulate parent transforms and blend
the four joint influences in mesh order. Apply any rotation correctives
in bind space before skinning. The exact zero pose bypasses skinning.
See Google's [GNM equations](https://github.com/google/GNM/blob/main/gnm/shape/gnm_common.py).

GNMR v2 adds a link flag and four XYZ degree triples after translation
and before the weights. Joint order is neck, head, left eye, right eye.
Continue writing v1 for neutral linked poses. Reading v1 supplies those
defaults. Updating a pose obeys the same copy protection as slider edits.

## GNM workspace

Offer a built-in GNM tab in the Workspaces layout alongside the optional
OxyCharacter add-on. Keep the project and active piece in the same
document. An inspector next to the viewport hosts the same draft used
by Pieces → Add and Edit GNM shape. It offers local template selection,
saved-shape editing and direct access to identity, expression and pose.
The ordinary floating editor takes over when leaving the workspace with
a draft. Apply and Cancel remain explicit. The applied mesh is immediately
available for sculpting in any workspace.

## Body posing

On the Body template, the same Pose page selects one of the 64 control
joints by name. Adjust the three components of a local rotation vector
in degrees. Its direction is the axis and its length is the angle, up to
180°. The Z axis runs along the bone. Keep identity, expression and piece
placement independent of pose.

Follow the [Body specification](https://github.com/google/GNM/blob/main/gnm/shape/README_BODY.md)
and the [swing-twist equations](https://github.com/google/GNM/blob/main/gnm/shape/gnm_deformation_rig.py).
Use the archive's joint order, parent indices, identity-dependent pivots
and bone orientations. Compute forward kinematics before distributing
twist over the helper joints. Apply skin weights in source vertex order.
Use the collapsed weights only on archives without helper metadata.
A neutral pose keeps the original evaluation path.

Mirror edits reflects a rotation vector across the character's sagittal
plane in the bind frame, then expresses it in the paired bone's axes.
Only subsequent slider edits update the opposite joint. Reset joint
clears just the selected rotation. Reset pose clears all joint rotations.
Apply and Update commit the visible mesh and controls together.

GNMR v3 stores the archive digest and translation followed by one mirror
byte, 64 XYZ degree triples in archive order and the coefficient array.
The digest binds that order to the exact local NPZ. Keep v1 for neutral
unmirrored Body and v1/v2 for Head. The saved mesh opens without the
archive. Editing requires the original file and uses the same copy
protection as Head.

## Viewport posing

Show the rig on the Pose page for Body, Head and OpenXR Head. Pick a dot
to select a joint or use the panel for crowded joints. Draw the standard
rotation rings at that joint. The outer ring turns around the camera
axis. Use the editor's existing snap settings and Shift gesture. Leave
empty drags and navigation bindings available for moving the camera.

Return posed joint frames together with the preview mesh from the
same worker evaluation. Only draw the active pane's rig. Convert ring
motion back to the joint's original local frame, then reuse the slider
path for mirrored Body edits, linked eyes and angle limits. Escape
during a drag restores the controls from pointer down, including the
opposite side. Apply or Update still commits a single history entry.
Joint selection and overlay visibility are transient. Keep GNMR v1–v3.

## Identity and expression presets

Artists can reuse proportions across characters and audition expressions
without disturbing the pose. Put **Presets** on the Identity and Expression
pages of both GNM layouts. Save all sliders on the active page, including
those hidden by search. Use separate named libraries for each page and
exact NPZ digest. Keep these local to the application data directory.
Store only names, coefficients and compatibility metadata. Never store
a source path, basis data, pose or placement in a preset.

Load or randomize the active page in the draft. Blend from a snapshot
of its previous values so repeated adjustments never accumulate error.
A manual edit ends that blend. Randomize a small subset within the
template's declared ranges. Saving a preset is independent of applying
the draft. Apply and Update record the resulting weights with the mesh
in the usual undo step. Cancel discards draft edits. Keep GNMR v1–v3
so saved projects remain independent of the preset library.

## Pose presets

Reuse a pose or part of it in the Pose tab of either layout. Save named
presets locally for the exact template, independently of identity and
expression. Full pose stores every control rotation, including neutral
joints. Partial presets store only the chosen region in archive order.
Use joint names to define the regions. Upper body includes the spine,
shoulders, arms and elbows. Lower body includes hips, legs and feet.
Hands include wrists and fingers. Head includes neck and head. Gaze
includes both eyes and, on Head templates, the link setting.

Load previews the saved rotations. Blend from the starting pose to the
target without accumulating edits. Interpolate Body rotations on the
shortest arc and Head's bounded sliders in their native degree ranges.
Keep exact endpoints. A manual pose edit ends the blend. Mirroring copies
the chosen side to its partner using the rig's bind frames and leaves
midline joints alone. The Mirror edits switch remains a user preference
for subsequent edits. On Head templates a directional eye copy unlinks
gaze when the two angles differ.

Keep the preset library independent of Apply, Cancel and project history.
Apply and Update store the visible result and controls together using the
existing GNMR v1–v3 formats. Reopening a project needs no preset library.

## OxyForm and anatomical controls

Use **OxyForm** as the display name for the built-in workspace and
**Powered by Google GNM** beneath its heading. Keep the GNM layout key,
commands, preset paths and GNMR recipe identifiers intact. OxyCharacter
remains a separate optional tool.

Offer Body controls only for a compatible local Body rig. Drive named
skeletal coefficients on both sides together so existing asymmetry is
retained. Estimate standing height in centimetres from the neutral
crown and sole landmarks, independently of the current pose. Leg balance
transfers length between legs and torso. Arm length, shoulder width and
hip width adjust their respective paired channels. Compensate changes
in stature through the spine and legs.

Build is a leaner-to-fuller shape control. Estimate an outward direction
from the local body basis over a central torso band. It does not infer
weight, muscle mass or body composition. Keep the number of active basis
rows small and respect every native slider limit. Expose the detailed
controls on Identity as before.

Store only the resulting native identity weights. Recover the anatomical
values from those weights when reopening or leaving the detailed sliders.
Reuse the existing preset, preview, pose, undo and editable save paths.
No new project version, external model data or network access is needed.

## Head from photo

Use the [v4.0 GMR inference signature](https://github.com/google/GNM/tree/main/gnm/prediction)
on a centered, close portrait. This is one forward pass without face detection
or the iterative fitter. Keep camera placement and rotation out of the sculpt.
Only accept 253 identity and 383 expression values, finite and bounded by
the existing slider limits. Apply through the usual draft and GNMR history.

The optional helper runs locally with isolated Python, Pillow, NumPy and
LiteRT. It reads the published model after verifying its SHA-256, never
downloads anything, and sends only coefficients back to the loading worker.
Discard cancelled results. Do not persist the photo, path or camera metadata.

### Local setup

1. Put [gnm_head.npz](https://huggingface.co/google/gnm-v4/tree/main/v4_0)
   and [model.tflite](https://huggingface.co/google/gmr-v4/tree/main/v4_0/tflite/gmr_head)
   in the folder shown in **OxyForm > Photo setup**. Set `OXYFORM_DIR` before
   starting the app to choose another folder. Allow 2 GB of storage and several GB of free RAM.
2. Use a trusted Python 3.12 environment. Run `python -m pip install numpy Pillow ai-edge-litert`
   in it. Set `OXYBRUSH_PYTHON` to its interpreter before starting OxyBrush.
   Requires a platform with a compatible LiteRT wheel and access to the interpreter.
3. Select **Head from photo…**. Use a JPEG or PNG you have permission to use.
   Frame one face in the center square, with about 10% margin on each side.
   Review the result before applying. The model can produce a head even for a
   poor crop. It estimates shape and expression, without projecting textures.
   Cancel discards the result even if the helper is still finishing.
4. Reopen with the original Head NPZ. Neither the photo nor LiteRT is needed
   to edit the saved controls. For the optional integration test also set
   `OXYFORM_PORTRAIT` and run `cargo test --locked -p oxy-app --bin oxybrush gnm_photo_prediction -- --ignored`.

## Template manager

Keep one local library in the folder shown by OxyForm. Download opens
Google's official HTTPS link in the system browser. OxyBrush makes no
outbound requests. Pick the downloaded file with Install to copy it to
the library. Verify length and SHA-256 against Google's published v4.0
files while streaming to a temporary file on the dialog worker. Only a
complete match can replace an existing file. No paths are added to projects.

Use Open to start a managed shape. Use Refresh after adding or removing
files externally. Reopen controls continues to accept original archives
elsewhere. The optional model.tflite is only for Head from photo.

### Face and limb proportions

Face measures changes from the neutral identity in millimetres using bind-space region centroids. Cheek and eye widths use the left/right horizontal separation, nose projection uses depth relative to both cheeks, and chin length uses vertical separation from the upper lip. These are template estimates. The minimum-norm identity edit holds the other three measurements constant. Other contours can move with the learned basis. Missing landmarks or a singular basis disable these controls. Expression and posing are applied separately.

On Body, Arm balance transfers fractional length between upper arms and forearms. Finger length drives the hand chains together. Each control respects the native coefficient limits. The existing identity coefficients store all changes in presets and editable projects.

### Rigged FBX export

After the preview settles, **Export rigged FBX…** saves a binary FBX with the visible pose as its bind pose. Use **Reset pose** first if you prefer to start rigging in the neutral pose. The export uses the active identity and expression, the template UVs and the posed joint hierarchy. It does not apply the draft or change undo history.

Head uses four joints in canonical order. Body uses the 64 template controls. The current corrective deformations and fractional twists are part of the mesh. Helper weights are combined on their controlling joints for linear skinning. Subsequent posing in another program will not reproduce dynamic GNM correctives. This is a single skin, without animation tracks, identity sliders or the NPZ. Keep the editable project and original template for further OxyForm edits.
