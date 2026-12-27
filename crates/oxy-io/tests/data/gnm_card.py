"""Regenerate the original two-quad GNM reader fixture with NumPy."""
from pathlib import Path

import numpy as np

# Both cards use the same UV square. The tongue belongs on tile 1007.
names = ["skin", "left_eye", "right_eye", "eye_interiors", "eye_exteriors",
         "upper_teeth_and_gums", "lower_teeth_and_gums", "tongue"]
weights = np.zeros((len(names), 8), dtype="<f4")
weights[0, :4] = weights[-1, 4:] = 1
square = np.array([[0, 0], [1, 0], [1, 1], [0, 1]], dtype="<f4")
identity = np.zeros((2, 8, 3), dtype="<f4")
identity[0, 0, 0] = 0.125
identity[1, 5, 1] = -0.125
expression = np.zeros((1, 8, 3), dtype="<f4")
expression[0, 0, 0] = 0.0625
# Keep the eyes in reverse order to exercise name-based mapping.
joints = np.array([[0, 0, 0], [0, 1, 0], [1, 1, 0], [0, 1, 0]], dtype="<f4")
joint_basis = np.zeros((2, 4, 3), dtype="<f4")
joint_basis[0, 1:, 0] = 0.125
skin = np.zeros((4, 8), dtype="<f4")
skin[0, 0] = skin[1, 1:4] = skin[2, 4:6] = skin[3, 6:] = 1
skin[:, 3] = [0.5, 0.5, 0, 0]
np.savez_compressed(
    Path(__file__).with_suffix(".npz"),
    version="4.0",
    variant="head",
    identity_names=np.array(["head_000", "teeth_000"], dtype="<U9"),
    expression_names=np.array(["lower_face_region_000"], dtype="<U21"),
    vertex_identity_basis=identity,
    expression_basis=expression,
    template_vertex_positions=np.array(
        [[x, y, z] for z in [0, 0.1] for x, y in square], dtype="<f4"),
    quads=np.arange(8, dtype="<i4").reshape(2, 4),
    quad_uvs=np.stack([square, square]) * 0.75,
    vertex_group_names=np.array(names, dtype="<U32"),
    vertex_groups=weights,
    joint_names=np.array(["neck", "head", "right_eye", "left_eye"], dtype="<U9"),
    joint_parent_indices=np.array([0, 0, 1, 1], dtype="<i4"),
    template_joint_positions=joints,
    joint_identity_basis=joint_basis,
    skinning_weights=skin,
)
