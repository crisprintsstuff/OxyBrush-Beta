"""Local single-photo GMR v4.0 worker. Stdout is a fixed little-endian record."""
import hashlib
import os
import sys


def predict(model, portrait):
    import numpy as np
    from PIL import Image, ImageOps
    from ai_edge_litert.interpreter import Interpreter

    with Image.open(portrait, formats=["JPEG", "PNG"]) as image:
        if image.width * image.height > 32_000_000 or min(image.size) < 64:
            sys.exit("Choose a portrait at least 64 pixels wide and tall, up to 32 megapixels.")
        image = ImageOps.exif_transpose(image).convert("RGB")
        crop = ImageOps.fit(image, (252, 252), method=Image.Resampling.BILINEAR)
        pixels = np.asarray(crop, dtype=np.uint8)[None, ...]

    # Pin Google's exact GMR Head checkpoint before passing it to LiteRT.
    with open(model, "rb") as f:
        if (os.fstat(f.fileno()).st_size != 1872660656 or
                hashlib.file_digest(f, "sha256").hexdigest() !=
                "6ad55f8ce0404940b7ac1da758ec7a663f7b433de20f6d3146c41506ddf7e877"):
            sys.exit("Invalid GMR Head v4.0 checkpoint. Download the original model.tflite.")
    runtime = Interpreter(model_path=model, num_threads=2)
    result = runtime.get_signature_runner("inference")(color_image=pixels)
    values = []
    for key, count in [("identity.coefficients", 253), ("expression.coefficients", 383)]:
        part = result[key]
        if part.shape != (1, count) or not np.isfinite(part).all():
            sys.exit("Invalid GMR prediction.")
        values.append(part)
    sys.stdout.buffer.write(np.concatenate(values, axis=1).astype("<f4").tobytes())


if __name__ == "__main__":
    try:
        predict(sys.argv[1], sys.argv[2])
    except ImportError:
        sys.exit("Install numpy, Pillow and ai-edge-litert in the OXYBRUSH_PYTHON environment.")
    except (OSError, ValueError, RuntimeError, KeyError):
        sys.exit("Prediction failed. Check the portrait, available memory and LiteRT installation.")
