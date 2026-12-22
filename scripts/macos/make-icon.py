#!/usr/bin/env python3
"""生成 macOS 应用图标 scripts/macos/AppIcon.icns：深色圆角方块里一个终端提示符 `>_`。
需要 Pillow 和 macOS 自带的 iconutil。图标已提交到仓库，只有想改图标时才需要重新运行。"""
import subprocess, tempfile, pathlib
from PIL import Image, ImageDraw

S = 1024  # 母版尺寸；macOS 图标内容区约占 824，四周留白
here = pathlib.Path(__file__).parent
ui_assets = here.parent.parent / "crates" / "rd-host-ui" / "assets"

def master() -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    m, r = 100, 185
    box = (m, m, S - m, S - m)
    # 竖向渐变底：深青蓝到近黑
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    top, bot = (28, 58, 76), (10, 20, 30)
    for y in range(S):
        t = y / (S - 1)
        gd.line([(0, y), (S, y)], fill=tuple(int(top[i] + (bot[i] - top[i]) * t) for i in range(3)) + (255,))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle(box, radius=r, fill=255)
    img.paste(grad, (0, 0), mask)
    d = ImageDraw.Draw(img)
    green, w = (96, 226, 150, 255), 58
    # ">"：两段粗线，端点补圆
    pts = [(330, 400), (500, 530), (330, 660)]
    d.line(pts, fill=green, width=w, joint="curve")
    for p in (pts[0], pts[2]):
        d.ellipse((p[0] - w // 2, p[1] - w // 2, p[0] + w // 2, p[1] + w // 2), fill=green)
    # "_"：圆头横线
    x0, x1, y = 560, 720, 690
    d.line([(x0, y), (x1, y)], fill=(235, 242, 248, 255), width=w)
    for x in (x0, x1):
        d.ellipse((x - w // 2, y - w // 2, x + w // 2, y + w // 2), fill=(235, 242, 248, 255))
    return img

def main():
    base = master()
    with tempfile.TemporaryDirectory() as t:
        iconset = pathlib.Path(t) / "AppIcon.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            base.resize((size, size), Image.LANCZOS).save(iconset / f"icon_{size}x{size}.png")
            base.resize((size * 2, size * 2), Image.LANCZOS).save(iconset / f"icon_{size}x{size}@2x.png")
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(here / "AppIcon.icns")], check=True)
    ui_assets.mkdir(parents=True, exist_ok=True)
    base.resize((256, 256), Image.LANCZOS).save(ui_assets / "app-icon.png")
    # 托盘图标裁掉四周大留白（圆角方块边界在 100..924），只保留少量呼吸空间，在菜单栏和托盘里更清晰
    pad = 80
    tray_src = base.crop((pad, pad, S - pad, S - pad))
    tray_src.resize((64, 64), Image.LANCZOS).save(ui_assets / "tray-icon.png")
    # Android 8 以下用的位图图标（8 及以上走 res/ 里的自适应矢量图标）
    res = here.parent.parent / "apps" / "rd_app" / "android" / "app" / "src" / "main" / "res"
    legacy = base.crop((60, 60, S - 60, S - 60))
    for density, size in (("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)):
        legacy.resize((size, size), Image.LANCZOS).save(res / f"mipmap-{density}" / "ic_launcher.png")
    print("wrote", here / "AppIcon.icns")
    print("wrote", ui_assets / "app-icon.png")
    print("wrote", ui_assets / "tray-icon.png")

main()
