#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""RallyTune 应用图标生成器（纯 PIL，无第三方依赖）

用法：
  python tools/make_icon.py preview   # 生成候选方案预览图到 tools/preview/
  python tools/make_icon.py export    # 生成 assets/icon.ico + assets/icon.png

设计语言：
  - 圆角方形瓦片 + 深靛蓝→紫罗兰对角渐变 + 青色氛围光晕
  - 速度表盘：白色弧段 + 青柠色“高性能区”弧段 + 指针（Rally 速度 / Tune 调校）
"""

import math
import os
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
N = 1024          # 逻辑画布
SS = 4            # 超采样倍数
S = N * SS


def hex_rgb(h):
    h = h.lstrip("#")
    return tuple(int(h[i:i + 2], 16) for i in (0, 2, 4))


def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(3))


# ---------------------------- 背景 ---------------------------- #

def linear_gradient(size, c0, c1, horizontal=0.5):
    """对角线性渐变（左上 c0 → 右下 c1），小图生成后双三次放大，平滑无带宽。"""
    small = 128
    img = Image.new("RGB", (small, small))
    px = img.load()
    for y in range(small):
        for x in range(small):
            tx = x / (small - 1)
            ty = y / (small - 1)
            t = tx * horizontal + ty * (1.0 - horizontal)
            px[x, y] = lerp(c0, c1, t)
    return img.resize((size, size), Image.BICUBIC).convert("RGBA")


def radial_glow(size, color, cx, cy, radius, alpha):
    small = 128
    img = Image.new("RGBA", (small, small))
    px = img.load()
    for y in range(small):
        for x in range(small):
            dx = x / (small - 1) - cx
            dy = y / (small - 1) - cy
            d = math.hypot(dx, dy) / radius
            if d >= 1.0:
                px[x, y] = (0, 0, 0, 0)
            else:
                a = int(alpha * (1.0 - d) ** 2 * 255)
                px[x, y] = (color[0], color[1], color[2], max(0, a))
    return img.resize((size, size), Image.BICUBIC)


def tile_mask(size):
    """圆角方形蒙版（超采样后缩小 → 边缘抗锯齿）"""
    big = Image.new("L", (size * 2, size * 2), 0)
    d = ImageDraw.Draw(big)
    r = int(size * 2 * 0.225)
    d.rounded_rectangle((0, 0, size * 2 - 1, size * 2 - 1), radius=r, fill=255)
    return big.resize((size, size), Image.LANCZOS)


def render_background():
    # 左上深靛蓝 → 右下亮紫罗兰
    bg = linear_gradient(N, hex_rgb("#12143F"), hex_rgb("#4B34E8"), horizontal=0.45)
    # 中下部青色氛围光
    glow = radial_glow(N, hex_rgb("#38BDF8"), 0.56, 0.60, 0.62, 0.30)
    bg.alpha_composite(glow)
    # 顶部轻微高光，增加玻璃质感
    top = radial_glow(N, (255, 255, 255), 0.30, 0.02, 0.55, 0.10)
    bg.alpha_composite(top)
    mask = tile_mask(N)
    out = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    out.paste(bg, (0, 0), mask)
    # 内描边高光
    edge = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ed = ImageDraw.Draw(edge)
    inset = int(N * 0.012 * SS)
    ed.rounded_rectangle(
        (inset, inset, S - 1 - inset, S - 1 - inset),
        radius=int(N * 0.215 * SS),
        outline=(255, 255, 255, 38),
        width=int(N * 0.010 * SS),
    )
    out.alpha_composite(edge.resize((N, N), Image.LANCZOS))
    return out


# ---------------------------- 绘制工具 ---------------------------- #

def new_overlay():
    return Image.new("RGBA", (S, S), (0, 0, 0, 0))


def pt(angle_deg, radius, cx=512.0, cy=556.0):
    """表盘极坐标 → 画布坐标（PIL 角度：3 点方向为 0°，顺时针）"""
    a = math.radians(angle_deg)
    return (cx + math.cos(a) * radius, cy + math.sin(a) * radius)


def arc_mask(cx, cy, r, w, a0, a1, caps=True):
    """精确等宽的圆弧蒙版（L 模式）：圆环 ∩ 扇形，再并上端点圆帽。逻辑坐标 → 内部乘 SS。"""
    m = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(m)
    cx_, cy_, r_, w_ = cx * SS, cy * SS, r * SS, w * SS
    ro, ri = r_ + w_ / 2, r_ - w_ / 2
    # 圆环
    d.ellipse((cx_ - ro, cy_ - ro, cx_ + ro, cy_ + ro), fill=255)
    d.ellipse((cx_ - ri, cy_ - ri, cx_ + ri, cy_ + ri), fill=0)
    # 扇形（覆盖整个表盘足以容纳弧段）
    wedge = Image.new("L", (S, S), 0)
    wd = ImageDraw.Draw(wedge)
    wd.pieslice((cx_ - ro, cy_ - ro, cx_ + ro, cy_ + ro), a0, a1, fill=255)
    m = ImageChops.multiply(m, wedge)
    if caps:
        d = ImageDraw.Draw(m)
        for a in (a0, a1):
            px, py = pt(a, r_, cx_, cy_)
            d.ellipse((px - w_ / 2, py - w_ / 2, px + w_ / 2, py + w_ / 2), fill=255)
    return m


def scaled(points):
    return [(int(round(x * SS)), int(round(y * SS))) for (x, y) in points]


def circle_mask(cx, cy, radius):
    m = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(m)
    d.ellipse(
        ((cx - radius) * SS, (cy - radius) * SS, (cx + radius) * SS, (cy + radius) * SS),
        fill=255,
    )
    return m


def paste_color(ov, mask, color):
    layer = Image.new("RGBA", (S, S), color)
    layer.putalpha(mask)
    ov.alpha_composite(layer)


def paste_gradient(ov, mask, c0, c1, horizontal=1.0):
    grad = linear_gradient(S, hex_rgb(c0), hex_rgb(c1), horizontal=horizontal)
    grad.putalpha(mask)
    ov.alpha_composite(grad)


def rounded_poly_points(points, radius, steps=20):
    """把多边形的每个顶点替换为相切圆弧（纯几何计算，圆角精确、无接缝）"""
    n = len(points)
    out = []
    for i in range(n):
        v = points[i]
        p_prev = points[(i - 1) % n]
        p_next = points[(i + 1) % n]

        def norm(dx, dy):
            l = math.hypot(dx, dy)
            return dx / l, dy / l

        u1 = norm(p_prev[0] - v[0], p_prev[1] - v[1])
        u2 = norm(p_next[0] - v[0], p_next[1] - v[1])
        phi = math.acos(max(-1.0, min(1.0, u1[0] * u2[0] + u1[1] * u2[1])))
        if phi < 1e-3 or phi > math.pi - 1e-3:
            out.append(v)
            continue
        t = radius / math.tan(phi / 2.0)
        t1 = (v[0] + u1[0] * t, v[1] + u1[1] * t)
        t2 = (v[0] + u2[0] * t, v[1] + u2[1] * t)
        bx, by = norm(u1[0] + u2[0], u1[1] + u2[1])
        dc = radius / math.sin(phi / 2.0)
        c = (v[0] + bx * dc, v[1] + by * dc)
        a1 = math.atan2(t1[1] - c[1], t1[0] - c[0])
        a2 = math.atan2(t2[1] - c[1], t2[0] - c[0])
        # 取经过圆弧内侧的短弧：由 a1 转向 a2，角度差取 [-pi, pi]
        da = a2 - a1
        while da > math.pi:
            da -= 2 * math.pi
        while da < -math.pi:
            da += 2 * math.pi
        for k in range(steps + 1):
            ang = a1 + da * k / steps
            out.append((c[0] + math.cos(ang) * radius, c[1] + math.sin(ang) * radius))
    return out


def rounded_polygon(ov, points, radius, fill):
    """圆角多边形：几何圆弧顶点 + 超采样填充"""
    layer = new_overlay()
    d = ImageDraw.Draw(layer)
    d.polygon(scaled(rounded_poly_points(points, radius)), fill=fill)
    ov.alpha_composite(layer)


def draw_needle(d, cx, cy, angle_deg, length, color, half_w=34.0, tail=56.0, tail_w=13.0, tip_r=10.0):
    a = math.radians(angle_deg)
    dx, dy = math.cos(a), math.sin(a)
    nx, ny = -dy, dx  # 垂直方向
    tip = (cx + dx * length, cy + dy * length)
    p1 = (cx + nx * half_w - dx * 10, cy + ny * half_w - dy * 10)
    p2 = (cx - nx * half_w - dx * 10, cy - ny * half_w - dy * 10)
    t1 = (cx - dx * tail + nx * tail_w, cy - dy * tail + ny * tail_w)
    t2 = (cx - dx * tail - nx * tail_w, cy - dy * tail - ny * tail_w)
    d.polygon(scaled([tip, p1, t1, t2, p2]), fill=color)
    d.ellipse(
        ((tip[0] - tip_r) * SS, (tip[1] - tip_r) * SS, (tip[0] + tip_r) * SS, (tip[1] + tip_r) * SS),
        fill=color,
    )


def draw_hub(d, cx, cy, outer_r=66.0, inner_r=26.0, inner_fill=(45, 42, 150, 255)):
    d.ellipse(
        ((cx - outer_r) * SS, (cy - outer_r) * SS, (cx + outer_r) * SS, (cy + outer_r) * SS),
        fill=(255, 255, 255, 255),
    )
    d.ellipse(
        ((cx - inner_r) * SS, (cy - inner_r) * SS, (cx + inner_r) * SS, (cy + inner_r) * SS),
        fill=inner_fill,
    )


# ---------------------------- 候选方案 ---------------------------- #

WHITE = (250, 250, 255, 255)


def variant_gauge(segmented=True):
    """方案 A/B：速度表盘（白色弧段 + 青柠→青 高性能区 + 指针）"""
    ov = new_overlay()
    cx, cy, R, W = 512.0, 556.0, 284.0, 96.0

    if segmented:
        white_segs = [(150, 222), (234, 306)]
        accent = (318, 396)
    else:
        white_segs = [(150, 396)]
        accent = (330, 396)

    for (a0, a1) in white_segs:
        paste_color(ov, arc_mask(cx, cy, R, W, a0, a1), WHITE)
    paste_gradient(ov, arc_mask(cx, cy, R, W, accent[0], accent[1]), "#22D3EE", "#A3E635")

    d = ImageDraw.Draw(ov)
    draw_needle(d, cx, cy, 316.0, 204.0, WHITE, half_w=38.0, tail=58.0, tail_w=14.0, tip_r=11.0)
    draw_hub(d, cx, cy, outer_r=72.0, inner_r=28.0)
    return ov


def variant_playring():
    """方案 C：播放三角 + 环形加速弧"""
    ov = new_overlay()
    cx, cy, R, W = 512.0, 512.0, 300.0, 80.0
    # 白色半环（左上 → 右下），右侧一段留给青柠强调
    paste_color(ov, arc_mask(cx, cy, R, W, 110, 330), WHITE)
    paste_gradient(ov, arc_mask(cx, cy, R, W, -30 + 360 - 0, 360 + 110 - 30), "#22D3EE", "#A3E635") if False else None
    # 强调弧：从 -40°(320°) 到 +110°：跨 0° 需分段
    paste_gradient(ov, arc_mask(cx, cy, R, W, 322, 360), "#38BDF8", "#5EEAD4")
    paste_gradient(ov, arc_mask(cx, cy, R, W, 0, 110), "#5EEAD4", "#A3E635")

    # 实心圆角播放三角（向右）；三角形质心在 -w/6，右移 w/6 做视觉居中
    cyp = 512.0
    h = 166.0          # 半高
    w = 244.0          # 宽
    cxp = 512.0 + w / 6.0
    tri = [(cxp - w / 2, cyp - h), (cxp + w / 2, cyp), (cxp - w / 2, cyp + h)]
    rounded_polygon(ov, tri, 30.0, WHITE)
    return ov


def variant_bolt_play():
    """方案 D：播放三角 + 闪电镂空"""
    ov = new_overlay()
    cx, cy = 512.0, 512.0
    tri = [(cx - 150, cy - 232), (cx + 238, cy), (cx - 150, cy + 232)]
    rounded_polygon(ov, tri, 34.0, WHITE)

    bolt = [(cx + 8, cy - 146), (cx - 84, cy + 18), (cx - 8, cy + 18), (cx - 34, cy + 146),
            (cx + 86, cy - 28), (cx + 8, cy - 28)]
    hole = Image.new("L", (S, S), 0)
    hd = ImageDraw.Draw(hole)
    hd.polygon(scaled(bolt), fill=255)
    for (x, y) in bolt:
        r = 9
        hd.ellipse(((x - r) * SS, (y - r) * SS, (x + r) * SS, (y + r) * SS), fill=255)

    alph = ImageChops.subtract(ov.split()[3], hole)
    ov.putalpha(alph)
    grad = linear_gradient(S, hex_rgb("#7DD3FC"), hex_rgb("#A3E635"), horizontal=1.0)
    grad.putalpha(hole)
    ov.alpha_composite(grad)
    return ov


def variant_monogram():
    """方案 E：R 字母 + 青柠速度弧"""
    ov = new_overlay()
    d = ImageDraw.Draw(ov)
    font = ImageFont.truetype(r"C:\Windows\Fonts\seguibl.ttf", int(640 * SS))
    text = "R"
    bbox = d.textbbox((0, 0), text, font=font)
    tw = bbox[2] - bbox[0]
    tx = (S - tw) / 2 - bbox[0] - 12 * SS
    ty = (S - 640 * SS) / 2 - bbox[1] + 24 * SS
    d.text((tx, ty), text, font=font, fill=WHITE)
    # 右下角一抹青柠速度弧
    paste_gradient(ov, arc_mask(512, 512, 430, 30, 35, 75), "#22D3EE", "#A3E635")
    return ov


# ---------------------------- 合成与导出 ---------------------------- #

def compose(overlay, bg=None):
    bg = bg or render_background()
    ov = overlay.resize((N, N), Image.LANCZOS)
    out = bg.copy()
    out.alpha_composite(ov)
    return out


def render_variant(name):
    bg = render_background()
    if name == "gauge_seg":
        return compose(variant_gauge(True), bg)
    if name == "gauge":
        return compose(variant_gauge(False), bg)
    if name == "playring":
        return compose(variant_playring(), bg)
    if name == "bolt":
        return compose(variant_bolt_play(), bg)
    if name == "mono":
        return compose(variant_monogram(), bg)
    raise SystemExit("unknown variant " + name)


def contact_sheet(names, out_path):
    """候选对比图：大图 256，下方深色底上的 64/48/32/24/16 实际尺寸"""
    cell_w = 300
    pad = 24
    W = pad + len(names) * cell_w
    H = pad + 290 + 140
    sheet = Image.new("RGB", (W, H), (243, 244, 246))
    d = ImageDraw.Draw(sheet)
    try:
        title_font = ImageFont.truetype(r"C:\Windows\Fonts\segoeui.ttf", 19)
    except Exception:
        title_font = ImageFont.load_default()
    dark = Image.new("RGB", (W, 128), (18, 20, 24))
    sheet.paste(dark, (0, pad + 290))
    for i, name in enumerate(names):
        icon = render_variant(name)
        x = pad + i * cell_w
        big = icon.resize((256, 256), Image.LANCZOS)
        sheet.paste(big, (x, pad), big)
        d.text((x, pad + 264), name, fill=(55, 65, 81), font=title_font)
        sx = x
        for sz in (64, 48, 32, 24, 16):
            sm = icon.resize((sz, sz), Image.LANCZOS)
            sheet.paste(sm, (sx, pad + 290 + 30 + (64 - sz)), sm)
            sx += sz + 14
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    sheet.save(out_path)
    print("saved", out_path)


def export(variant="gauge_seg"):
    icon = render_variant(variant)
    assets = os.path.join(ROOT, "assets")
    os.makedirs(assets, exist_ok=True)
    ico = os.path.join(assets, "icon.ico")
    png = os.path.join(assets, "icon.png")
    icon.resize((512, 512), Image.LANCZOS).save(png)
    icon.resize((1024, 1024), Image.LANCZOS).save(os.path.join(assets, "icon-1024.png"))
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    icon.save(ico, format="ICO", sizes=[(s, s) for s in sizes])
    print("saved", ico, os.path.getsize(ico), "bytes")
    print("saved", png)


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "preview"
    if cmd == "preview":
        contact_sheet(["playring", "gauge_seg", "bolt", "mono"], os.path.join(ROOT, "tools", "preview", "candidates.png"))
    elif cmd == "export":
        export(sys.argv[2] if len(sys.argv) > 2 else "playring")
    else:
        print(__doc__)
