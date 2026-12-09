# RFC 0080 · Viewport Measure

Open **Tools > Measure…** or search for Measure in the command palette.
Click two points for a straight-line distance, or three points for an
angle centered on the second point. The viewport shows the captured points
and segments. The Measure panel shows the result, including signed X, Y,
and Z offsets for distance, and can copy it to the clipboard.

Pick the nearest visible editable mesh under the cursor. Optional vertex
snapping chooses the closest corner of the hit triangle. The tool raycasts
on click so a dense sculpt needs no extra geometry or continuous sampling
while the pointer moves. Navigation keeps its existing bindings. A primary
press in empty space orbits the view.

Use the existing scene scale and **Preferences > Units**. Measurements are
fixed world-space points, even when the camera moves. They belong to the
open project tab. Clearing the measurement, closing the tool, or replacing
the project releases them. The tool leaves the mesh and project data intact.
The built-in Measure plugin remains available for mesh dimensions and volume.

The first version holds one measurement at a time. Use **Remove last** to
replace a point, or click another surface point after finishing to begin a
new measurement. Temporary mesh previews and comparison views pause picking.
