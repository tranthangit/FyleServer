#!/usr/bin/env python3
"""Tạo icon ứng dụng, logo trong ứng dụng và ảnh cho trình cài đặt từ một tệp logo.

    python scripts/make_brand_assets.py <logo.png>
    cd desktop && pnpm tauri icon src-tauri/app-icon.png

Nền trắng quanh logo được làm trong suốt (loang màu từ bốn góc), nên chữ F trắng bên
trong được giữ nguyên. Cần Pillow.
"""
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
TAURI = ROOT / "desktop" / "src-tauri"
MARKER = (255, 0, 255, 255)


def transparent_logo(source: Path) -> Image.Image:
    image = Image.open(source).convert("RGBA")
    width, height = image.size
    for corner in [(0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1)]:
        ImageDraw.floodfill(image, corner, MARKER, thresh=70)
    pixels = image.load()
    for y in range(height):
        for x in range(width):
            if pixels[x, y] == MARKER:
                pixels[x, y] = (0, 0, 0, 0)
    # Cắt theo khối màu xanh của logo, bỏ các chi tiết lạc ngoài nó (ví dụ dấu chìm ở góc ảnh).
    blue = [(x, y) for y in range(0, height, 2) for x in range(0, width, 2)
            if pixels[x, y][3] and pixels[x, y][2] > 170 and pixels[x, y][0] < 110]
    box = (min(x for x, _ in blue), min(y for _, y in blue), max(x for x, _ in blue) + 2, max(y for _, y in blue) + 2)
    return image.crop(box)


def fit(logo: Image.Image, size: int, scale: float = 1.0) -> Image.Image:
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    inner = round(size * scale)
    ratio = inner / max(logo.size)
    resized = logo.resize((round(logo.width * ratio), round(logo.height * ratio)), Image.LANCZOS)
    canvas.alpha_composite(resized, ((size - resized.width) // 2, (size - resized.height) // 2))
    return canvas


def font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont:
    for name in (["segoeuib.ttf", "arialbd.ttf"] if bold else ["segoeui.ttf", "arial.ttf"]):
        try:
            return ImageFont.truetype(name, size)
        except OSError:
            continue
    return ImageFont.load_default()


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if sys.argv[1:] == ["--installer-only"]:
        # Chỉ vẽ lại ảnh của trình cài đặt từ icon đã có, ví dụ khi đổi dòng mô tả.
        icon = Image.open(TAURI / "app-icon.png").convert("RGBA")
        logo = icon.crop(icon.getbbox())
    else:
        logo = transparent_logo(Path(sys.argv[1]))
        fit(logo, 1024, 0.94).save(TAURI / "app-icon.png")
        assets = ROOT / "desktop" / "src" / "assets"
        assets.mkdir(exist_ok=True)
        fit(logo, 160).save(assets / "logo.png")

    # Ảnh bên trái trang chào và trang hoàn tất của trình cài đặt (164 × 314, BMP 24 bit).
    sidebar = Image.new("RGB", (164, 314), "#f2f6fb")
    draw = ImageDraw.Draw(sidebar)
    for y in range(214, 314):
        mix = (y - 214) / 100
        draw.line([(0, y), (164, y)], fill=(round(90 - 55 * mix), round(165 - 79 * mix), round(255 - 31 * mix)))
    mark = fit(logo, 84)
    sidebar.paste(mark, (40, 46), mark)
    draw.text((82, 150), "FyleServer", font=font(19, True), fill="#14213d", anchor="mm")
    draw.text((82, 173), "SFTP, FTPS & FTP Server", font=font(11), fill="#5f6f8a", anchor="mm")
    draw.text((82, 188), "for Windows", font=font(11), fill="#5f6f8a", anchor="mm")
    sidebar.save(TAURI / "nsis" / "sidebar.bmp")

    # Ảnh góc phải phần đầu các trang còn lại (150 × 57).
    header = Image.new("RGB", (150, 57), "#ffffff")
    small = fit(logo, 41)
    header.paste(small, (150 - 41 - 10, 8), small)
    header.save(TAURI / "nsis" / "header.bmp")
    print("đã tạo app-icon.png, src/assets/logo.png, nsis/sidebar.bmp, nsis/header.bmp")


if __name__ == "__main__":
    main()
