# RFC 0088 · Project viewport

**Status** · Working cameras and viewport appearance in desktop Beta development

[Beta issue #330](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/330)

An `.oxb` opens using its working viewport. Save records each pane's orbit
target, distance, orientation, vertical field of view, and projection.
Split orientation, divider position, and the active pane also follow the
project. Switching tabs restores the working arrangement of that tab.

The optional, versioned `VIEW` section stores the two cameras in pane order.
Older files open framed with the preferred lens and split layout. Older
readers can skip this section and still open the scene. Named presentation
cameras continue to use the existing `CAMR` section.

View navigation alone doesn't mark the project modified. Saving explicitly
captures the current view, and autosave captures the view along with its
other edits. File > Revert keeps the current camera and split view while
restoring the saved scene.

The optional `VAPP` section saves the scene matcap, viewport light rig,
shading, background, wireframe, floor grid, X-ray and display overlays.
Each tab owns these settings. Existing piece materials are saved with
their pieces. A custom matcap is looked up by name in the local matcap
library. When the image is missing, the viewport shows the saved built-in
fallback and preserves the custom reference on save.
Files without `VAPP` use the application preferences.
