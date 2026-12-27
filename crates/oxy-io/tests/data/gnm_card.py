"""Regenerate the original two-quad GNM reader fixture with NumPy."""
from pathlib import Path

import numpy as np

# Both cards use the same UV square. The tongue belongs on tile 1007.
names = ["skin", "left_eye", "right_eye", "eye_interiors", "eye_exteriors",
         "upper_teeth_and_gums", "lower_teeth_and_gums", "tongue"]
weights = np.zeros((len(names), 8), dtype="<f4")
weights[0, :4] = weights[-1, 4:] = 1
square = np.array([[0, 0], [1, 0], [1, 1], [0, 1]], dtype="<f4")
np.savez_compressed(
    Path(__file__).with_suffix(".npz"),
    version="4.0",
    variant="head",
    template_vertex_positions=np.array(
        [[x, y, z] for z in [0, 0.1] for x, y in square], dtype="<f4"),
    quads=np.arange(8, dtype="<i4").reshape(2, 4),
    quad_uvs=np.stack([square, square]) * 0.75,
    vertex_group_names=np.array(names, dtype="<U32"),
    vertex_groups=weights,
)
