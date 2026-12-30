"""Generate a multi-resolution Windows .ico icon from assets/logo.png."""

from pathlib import Path
from PIL import Image


def main() -> None:
    src = Path("assets/logo.png")
    dst = Path("assets/jelly-reader.ico")

    if not src.exists():
        raise FileNotFoundError(f"Missing source icon image: {src}")

    img = Image.open(src).convert("RGBA")
    img.thumbnail((256, 256), Image.Resampling.LANCZOS)

    canvas = Image.new("RGBA", (256, 256), (0, 0, 0, 0))
    offset = ((256 - img.width) // 2, (256 - img.height) // 2)
    canvas.paste(img, offset, img)

    canvas.save(
        dst,
        format="ICO",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    print(f"Generated {dst} successfully.")


if __name__ == "__main__":
    main()
