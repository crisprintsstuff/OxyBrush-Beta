# RFC 0064 — Paint Groups selection shapes

Paint Groups defaults to **Freehand**. Its shape picker also offers
Rectangle, Lasso, Circle, Ellipse, and Curve. The picker and **L** shortcut
keep the Paint Groups choice separate from masking and cutter shapes.

Drag a shape over the sculpt to assign its faces to one new group. Start
the gesture on a face with Alt held to grow its group. A finished gesture
is one Undo step. Shift retains the freehand smoothing gesture.

A face is included when its centre projects inside the shape or onto the
chosen side of a Curve. The selection uses the existing symmetry and
**Front faces only** settings and skips hidden faces. A gesture with no
affected faces adds no history entry. The Lasso icon uses a curved loop
and tail in all shape pickers.

[#666](https://github.com/crisprintsstuff/OxyBrush/issues/666) ·
[#667](https://github.com/crisprintsstuff/OxyBrush/issues/667)
