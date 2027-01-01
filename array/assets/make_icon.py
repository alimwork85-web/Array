"""Draw an app icon from scratch with Pillow and export .ico (16-256), PNGs and a preview sheet.

Usage:  python make_icon.py <output_folder> [name]
Replace draw_symbol() with the new design and the COLORS with the app's own colors.
Draw on the 1024 canvas; everything is downscaled with LANCZOS, so thick shapes stay readable at 16 px.
"""
import os
import sys

from PIL import Image, ImageDraw

S = 1024                      # master canvas
MARGIN = 40                   # transparent margin around the rounded square (~4%)
RADIUS = 230                  # corner radius (~22%)
COLORS = {
    'top': (34, 146, 146),        # تدرّج الخلفية: فيروزي التطبيق في الأعلى
    'bottom': (18, 92, 98),       # ... فيروزي أعمق في الأسفل (دون كحلي ودون لمعة)
    'layer': (255, 248, 232, 255),       # الطبقات المستقرة: كريمي
    'layer_side': (207, 196, 166, 255),  # ... وسُمكها
    'moving': (240, 178, 74, 255),       # الطبقة النازلة إلى مكانها: كهرماني
    'moving_side': (194, 127, 30, 255),
}
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]
PREVIEW_SIZES = [16, 24, 32, 48, 256]
SMALL = 24                     # حتى هذا الحجم يُستعمل رسم أكبر وأبسط


def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3))


def background():
    """Rounded square with a soft vertical gradient, flat (no gloss highlight)."""
    grad = Image.new('RGB', (S, S))
    gd = ImageDraw.Draw(grad)
    for y in range(S):
        gd.line([(0, y), (S, y)], fill=lerp(COLORS['top'], COLORS['bottom'], y / (S - 1)))
    mask = Image.new('L', (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([MARGIN, MARGIN, S - MARGIN, S - MARGIN], radius=RADIUS, fill=255)
    img = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    img.paste(grad, (0, 0), mask)
    return img


def rounded_polygon(d, points, color, width):
    """مضلّع بزوايا مستديرة: تعبئة، ثم حدّ سميك بدائرة عند كل رأس."""
    d.polygon(points, fill=color)
    d.line(points + points[:1], fill=color, width=width)
    for x, y in points:
        d.ellipse([x - width / 2, y - width / 2, x + width / 2, y + width / 2], fill=color)


def slab(d, y, w, t, top, side):
    """طبقة بمنظور متساوي القياس: y مركز وجهها، وw نصف عرضها، وt سُمكها. الرسم بضعف المقاس."""
    x, y, w, h, t, edge = S, y * 2, w * 2, w, t * 2, 112
    rounded_polygon(d, [(x - w, y), (x, y - h), (x + w, y), (x + w, y + t), (x, y + h + t), (x - w, y + t)], side, edge)
    rounded_polygon(d, [(x - w, y), (x, y - h), (x + w, y), (x, y + h)], top, edge)


def draw_symbol(img, small=False):
    """«نضيد»: طبقات مصفوفة بعضها فوق بعض، والأخيرة (كهرمانية) تنزل إلى مكانها.
    الرسم الصغير أعرض وبطبقة كريمية واحدة، لأن الثلاث تختلط بحجم 16 بكسل."""
    layer = Image.new('RGBA', (S * 2, S * 2), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    w, t, settled, moving = (330, 110, [620], 330) if small else (275, 74, [655, 510], 300)
    for y in settled:
        slab(d, y, w, t, COLORS['layer'], COLORS['layer_side'])
    slab(d, moving, w, t, COLORS['moving'], COLORS['moving_side'])
    img.alpha_composite(layer.resize((S, S), Image.LANCZOS))


def render(size, img, small_img):
    return (small_img if size <= SMALL else img).resize((size, size), Image.LANCZOS)


def preview_sheet(img, small_img):
    """The icon at real sizes on light and dark backgrounds: check that 16 and 32 px still read clearly."""
    pad, gap = 24, 28
    width = pad * 2 + sum(PREVIEW_SIZES) + gap * (len(PREVIEW_SIZES) - 1)
    height = pad * 2 + max(PREVIEW_SIZES) * 2 + gap
    sheet = Image.new('RGBA', (width, height), (255, 255, 255, 255))
    ImageDraw.Draw(sheet).rectangle([0, height // 2, width, height], fill=(32, 34, 38, 255))
    for row, top in enumerate((pad, pad + max(PREVIEW_SIZES) + gap)):
        x = pad
        for size in PREVIEW_SIZES:
            small = render(size, img, small_img)
            sheet.alpha_composite(small, (x, top + (max(PREVIEW_SIZES) - size) // 2))
            x += size + gap
    return sheet


def main(out_dir, name='app'):
    os.makedirs(out_dir, exist_ok=True)
    img = background()
    small_img = img.copy()
    draw_symbol(img)
    draw_symbol(small_img, small=True)
    img.save(os.path.join(out_dir, f'{name}-1024.png'))
    img.resize((256, 256), Image.LANCZOS).save(os.path.join(out_dir, f'{name}-256.png'))
    icons = [render(s, img, small_img) for s in ICO_SIZES]
    icons[-1].save(os.path.join(out_dir, f'{name}.ico'), sizes=[(s, s) for s in ICO_SIZES], append_images=icons[:-1])
    preview_sheet(img, small_img).save(os.path.join(out_dir, f'{name}-preview.png'))
    print('written:', ', '.join(f'{name}{suffix}' for suffix in ('.ico', '-256.png', '-1024.png', '-preview.png')))


if __name__ == '__main__':
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else 'app')
