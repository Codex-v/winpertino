"""Original gradient-wave wallpaper, 1920x1080. Usage: python make_wallpaper.py"""
import numpy as np
from PIL import Image
W, H, S = 1920, 1080, 2
x, y = np.meshgrid(np.linspace(0, 1, W * S), np.linspace(0, 1, H * S))
def rgb(h): return np.array([int(h[i:i + 2], 16) for i in (0, 2, 4)], float)
img = rgb("1b1f4b") * (1 - y[..., None]) + rgb("e0607e") * y[..., None]
waves = [("3a2c82", "7a3fa8", .30, .10, 1.1, .2), ("5b35a8", "c2478f", .44, .11, 1.3, 1.5), ("a23c98", "f0705f", .58, .09, 1.0, 3.0),
         ("d9507a", "ffa45c", .71, .08, 1.5, 4.4), ("2a2268", "8a3a98", .85, .07, 1.2, 5.6)]
for a, b, base, amp, freq, ph in waves:
    edge = base + amp * np.sin(2 * np.pi * freq * x + ph) + amp * .35 * np.sin(2 * np.pi * freq * 1.9 * x + ph * 2)
    d = y - edge
    shadow = np.exp(-np.clip(-d, 0, None) / .035) * .30 * (d < 0)
    img *= (1 - shadow)[..., None]
    mix = np.clip(x * .6 + d * 1.3, 0, 1)[..., None]
    fill = rgb(a) * (1 - mix) + rgb(b) * mix + (np.exp(-np.clip(d, 0, None) / .02) * 26)[..., None]
    m = np.clip(d * H * S / 2 + .5, 0, 1)[..., None]
    img = img * (1 - m) + fill * m
img += np.random.default_rng(1).normal(0, 1.2, img.shape)  # dither, avoids banding
Image.fromarray(np.clip(img, 0, 255).astype("uint8")).resize((W, H), Image.LANCZOS).save("wallpaper.png")
