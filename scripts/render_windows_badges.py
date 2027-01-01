"""Rebuild the embedded Windows badge masks with Pillow and the bundled Inter Bold."""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
CELL = 64
SCALE = 4
SIDE = CELL * SCALE
FONT = ImageFont.truetype(str(ROOT / "assets/fonts/Inter-Bold.ttf"), 192)


def label_mask(text: str) -> Image.Image:
    image = Image.new("L", (SIDE * 2, SIDE))
    draw = ImageDraw.Draw(image)
    draw.text((0, 0), text, anchor="lt", fill=255, font=FONT)
    ink = image.crop(image.getbbox())
    # Give the tiny 99+ label more height without widening it beyond the pill.
    width_limit, height_limit = [(42, 40), (50, 34), (53, 28)][len(text) - 1]
    height = height_limit * SCALE
    width = min(round(height * ink.width / ink.height), width_limit * SCALE)
    ink = ink.resize((width, height), Image.Resampling.LANCZOS)
    mask = Image.new("L", (SIDE, SIDE))
    mask.paste(ink, ((SIDE - width) // 2, (SIDE - height) // 2))
    return mask


def shape_mask(shape: str, inset: int = 0) -> Image.Image:
    mask = Image.new("L", (SIDE, SIDE))
    draw = ImageDraw.Draw(mask)
    edge = SIDE - 1
    if shape == "bubble":
        draw.rounded_rectangle((0, SCALE, edge, 55 * SCALE), 14 * SCALE, fill=255)
        draw.polygon([(12 * SCALE, 52 * SCALE), (12 * SCALE, edge),
                      (31 * SCALE, 53 * SCALE)], fill=255)
    elif shape == "disc":
        draw.ellipse((inset, inset, edge - inset, edge - inset), fill=255)
    else:
        y = 7 * SCALE + inset
        draw.rounded_rectangle((inset, y, edge - inset, edge - y),
                               17 * SCALE - inset, fill=255)
    return mask


def main() -> None:
    # Tiles 0..99 contain 1..99 and 99+. The last row holds reusable silhouettes.
    masks = [label_mask(str(i)) for i in range(1, 100)] + [label_mask("99+")]
    masks.append(shape_mask("bubble"))
    for shape in ("disc", "pill"):
        masks.extend((shape_mask(shape), shape_mask(shape, 2 * SCALE)))
    sheet = Image.new("L", (10 * CELL, 11 * CELL))
    for i, mask in enumerate(masks):
        sheet.paste(mask.resize((CELL, CELL), Image.Resampling.LANCZOS),
                    ((i % 10) * CELL, (i // 10) * CELL))
    sheet.save(ROOT / "assets/windows-badges.png", optimize=True)


if __name__ == "__main__":
    main()
