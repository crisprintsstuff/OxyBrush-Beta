# Oxy suite design guide

Use this guide when designing or reviewing OxyBrush, OxyCharacter, OxyStudio,
OxyConvert, and future Oxy tools. Share the visual language and familiar
controls. Give each app a workspace suited to its job.

## Visual language

- Use the app theme for type, surfaces, borders, icons, and spacing. Use the
  configured accent for active tools, selection, and primary actions. Give
  selected, focused, and disabled states a visible cue beyond color.
- Group related controls with alignment, spacing, and dividers. Keep labels
  short and consistent across menus, tooltips, search, and documentation.
  Give unfamiliar icon buttons a tooltip and an accessible name.
- Give the main work area the most room. In Brush and Character this is
  the viewport. In Studio it is the Apps, Tools, or Recent view the user
  opened. In Convert it is the file list and conversion settings.

## Window and workspace

- Use native window controls and platform conventions for File menus,
  shortcuts, and file dialogs. On macOS use the system menu bar and
  Command shortcuts where the platform expects them.
- Put document navigation and workspace tabs on one row when they fit.
  In document-based apps, keep the active project tab visible even when
  only one project is open. Keep project names readable and make the
  full name available when a tab is truncated.
- Give frequently adjusted controls room to work. In OxyBrush, put
  Undo, Redo, and mirror axes in the header so brush sliders have longer
  tracks. At narrow widths, move secondary controls to an overflow menu
  or another row before squeezing the sliders.
- Keep panel positions, collapse state, and chosen tabs when users switch
  workflows or reopen the app. Offer a reset to the default layout.
  Keep floating tool panels movable and within reach.

## Commands and feedback

- Give each setting a clear home. Let menu commands and shortcuts open
  that panel or invoke the same action. Use the same enabled state and
  undo behavior across all entry points.
- Keep controls under the pointer steady while the user is dragging.
  Reserve space for status text that can appear during a gesture. Let
  users drag common numeric controls and type precise values where useful.
- Support keyboard navigation with visible focus. Use Enter to confirm
  a rename or numeric edit, and Escape to cancel an in-progress edit.
  Check pen input as well as mouse input in canvas tools.
- Make the boundary between preview and commit clear. Use consistent
  Apply and Cancel actions for reversible previews. Run expensive work
  in the background and show its status in the app's existing feedback
  area.

## Review a UI change

- Compare a normal desktop window and a narrow one. Open one project
  and several if the app supports them.
- Try the primary action with mouse and keyboard, and with a pen for
  brush or canvas controls. Check focus, Cancel, and Undo where they
  apply.
- Verify menu paths and shortcuts on each supported platform affected
  by the change. Include before-and-after screenshots for layout PRs.

The workspace and docking RFCs describe how these patterns are used in
OxyBrush. [Desktop workspaces](rfcs/0062-desktop-workspaces.md) ·
[Dockable menus](rfcs/0061-dockable-menus.md) ·
[Theme controls](rfcs/0014-theme-window.md)
