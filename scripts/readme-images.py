#!/usr/bin/env python3
"""Рисует картинки для README в docs/images.

Окна настоящие: отладочная сборка Rune рисует приложение без экрана (`--snap`) и повторяет ввод
из сценария. Документы берутся из примеров, папки временные, поэтому ни библиотека, ни iCloud
владельца в кадр не попадают. Скрипт добавляет кнопки окна, фон и тень.

Нужны Rust, Xcode 27 с Icon Composer, Pillow и ffmpeg. Nimi, Leko и Pona на время съёмки закройте:
вторая копия передаёт работу первой и ничего не рисует.

    python3 scripts/readme-images.py
"""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs" / "images"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
FONT = "/System/Library/Fonts/SFNS.ttf"
APPS = ["Nimi", "Leko", "Pona"]

# Файлы в подставном iCloud. Содержимое не нужно: в кадр попадают только названия.
ICLOUD = ["Work/Interview Questions", "Home/Lease", "Travel/Packing List", "Cover Letter"]
WORK = "fold-com~apple~CloudDocs/Work"
# Поддельный Google из этого же репозитория. Вход и с ним открыл бы браузер, поэтому приложение
# находит Google уже подключённым, как после перезапуска.
GOOGLE_PORT = 8099
CONNECTED = {"version": 1, "account": "", "loaded": False, "open": [], "items": []}


def tap(t, key=None, **more):
    return {"t": t, "type": "tap", **({"key": key} if key else {}), **more}


def away(t, x, y):
    """Уводит указатель, чтобы в кадре не осталось подсветки под ним."""
    return {"t": t, "type": "move", "x": x, "y": y}


# Сцена: приложение, размер окна в пунктах, время кадра, ввод. Координаты верны для этого размера.
SCENES = {
    "nimi": ("nimi", (1000, 640), 4.0, [tap(0.3, "connect-icloud"), tap(2.0, WORK, wait_s=3), away(2.6, 985, 300)]),
    "leko": ("leko", (1100, 640), 1.5, [{"t": 0.3, "type": "drag", "key": "E2", "to": "E11", "dur": 0.4}, away(1.0, 1000, 500)]),
    "pona": ("pona", (1000, 640), 0.9, [tap(0.3, x=440, y=390), away(0.6, 985, 300)]),
    "leko-formats": ("leko", (1000, 640), 1.2, [tap(0.3, "C4"), tap(0.7, "menu-format"), away(0.9, 300, 600)]),
    "pona-reading": ("pona", (860, 640), 2.0, [
        tap(0.3, "reading"), {"t": 0.8, "type": "wheel", "x": 600, "y": 400, "dy": -2000}, away(1.2, 845, 300),
    ]),
    # Для обложки окна уже и без боковой панели: так видно, чем приложения отличаются.
    "hero-nimi": ("nimi", (760, 640), 0.9, [tap(0.3, "hide-sidebar"), away(0.6, 750, 300)]),
    "hero-leko": ("leko", (760, 640), 1.5, [
        tap(0.3, "hide-sidebar"), {"t": 0.6, "type": "drag", "key": "D2", "to": "D11", "dur": 0.4}, away(1.2, 700, 560),
    ]),
    "hero-pona": ("pona", (760, 640), 0.9, [tap(0.3, "hide-sidebar"), away(0.6, 750, 300)]),
}
# iCloud и Google читают отдельные потоки, и на виртуальных часах съёмка их обгоняет.
REALTIME = {"nimi"}
WITH_GOOGLE = {"nimi"}

# Крупные планы: сцена, левый верхний угол вырезки в пунктах, подпись.
CLOSEUP = (470, 300)
FEATURES = [
    ("nimi", (0, 240), "iCloud and Google Drive in the sidebar"),
    ("leko-formats", (530, 0), "Currency, percent and date formats"),
    ("pona", (300, 285), "Markdown signs show only at the caret"),
    ("pona-reading", (300, 245), "Reading view with finished tables"),
]

THEMES = {
    "light": {"stops": [(246, 239, 233), (233, 234, 248), (226, 241, 240)], "text": (40, 42, 50), "shadow": 70},
    "dark": {"stops": [(15, 17, 26), (31, 27, 52), (16, 38, 48)], "text": (232, 233, 238), "shadow": 170},
}
# Фон под окном в цвете приложения.
TINTS = {
    "nimi": {"light": [(222, 238, 255), (196, 220, 252), (214, 226, 250)], "dark": [(12, 22, 44), (20, 44, 92), (14, 26, 54)]},
    "leko": {"light": [(226, 244, 229), (200, 232, 208), (218, 240, 230)], "dark": [(10, 28, 20), (20, 62, 40), (12, 34, 28)]},
    "pona": {"light": [(238, 232, 253), (218, 207, 249), (230, 226, 250)], "dark": [(24, 16, 44), (54, 36, 104), (30, 22, 58)]},
}


# --- Съёмка ---------------------------------------------------------------------------------------


def run(app, folder, events, args, google=False):
    """Запускает приложение без окна на свежих примерах."""
    with tempfile.TemporaryDirectory(dir=folder) as home:
        home = Path(home)
        for name in ICLOUD:
            f = home / "icloud" / "com~apple~CloudDocs" / f"{name}.docx"
            f.parent.mkdir(parents=True, exist_ok=True)
            f.touch()
        script = home / "script.json"
        script.write_text(json.dumps({"events": events}))
        env = {
            **os.environ,
            f"{app.upper()}_LIBRARY": str(home / "library"),
            "SHELF_ICLOUD": str(home / "icloud"),
            # Сервера обновлений на этом порту нет, поэтому кнопка обновления в кадре не появится.
            "SHELF_UPDATE_PORT": "1",
            # README английский, а macOS может быть на другом языке.
            "SHELF_LANG": "en",
        }
        if google:
            env["SHELF_GOOGLE_PORT"] = str(GOOGLE_PORT)

        def start(*args):
            subprocess.run([TARGET / "debug" / app, *map(str, args)], env=env, check=True,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        if google:
            # Примеры появляются только в новой папке, поэтому состояние кладём после первого запуска.
            start("--snap", home / "first.png")
            (home / "library" / "google.state").write_text(json.dumps(CONNECTED))
        start("--script", script, "--scale", "2", "--settle", *args)


def shoot(folder):
    for name, (app, (w, h), at, events) in SCENES.items():
        args = ["--size", f"{w}x{h}", "--at", at, "--snap", folder / f"{name}.png"]
        run(app, folder, events, args + (["--realtime"] if name in REALTIME else []), name in WITH_GOOGLE)
        if not (folder / f"{name}.png").exists():
            sys.exit(f"{app} ничего не нарисовал. Закройте установленное приложение и повторите.")


def icons():
    xcode = subprocess.run(["xcode-select", "-p"], capture_output=True, text=True, check=True).stdout.strip()
    ictool = Path(xcode).parent / "Applications/Icon Composer.app/Contents/Executables/ictool"
    for name in APPS:
        out = OUT / f"icon-{name.lower()}.png"
        subprocess.run([ictool, ROOT / "icons" / f"{name}.icon", "--export-image", "--output-file", out, "--platform", "macOS",
                        "--rendition", "Default", "--width", "256", "--height", "256", "--scale", "1"],
                       check=True, stdout=subprocess.DEVNULL)
        report(out)


# --- Рисование ------------------------------------------------------------------------------------


def rounded(im, radius):
    """Скругляет углы. Маска рисуется вчетверо крупнее, чтобы край был гладким."""
    big = Image.new("L", (im.width * 4, im.height * 4), 0)
    ImageDraw.Draw(big).rounded_rectangle((0, 0, big.width - 1, big.height - 1), radius * 4, fill=255)
    im.putalpha(big.resize(im.size, Image.LANCZOS))
    return im


def lights(im):
    """Кнопки окна: их рисует macOS, без экрана на их месте пусто."""
    size = 4
    big = Image.new("RGBA", (160 * size, 104 * size), (0, 0, 0, 0))
    d = ImageDraw.Draw(big)
    for i, color in enumerate([(255, 95, 87), (254, 188, 46), (40, 200, 64)]):
        x, y, r = (44 + 46 * i) * size, 52 * size, 14 * size
        d.ellipse((x - r, y - r, x + r, y + r), fill=color)
    im.alpha_composite(big.resize((160, 104), Image.LANCZOS))
    return im


def window(path, scale):
    im = rounded(lights(Image.open(path).convert("RGBA")), 24)
    return im.resize((round(im.width * scale), round(im.height * scale)), Image.LANCZOS)


def gradient(w, h, stops):
    small = Image.new("RGB", (64, 64))
    px = small.load()
    for y in range(64):
        for x in range(64):
            t = (x + y) / 126
            a, b, u = (stops[0], stops[1], t * 2) if t < 0.5 else (stops[1], stops[2], t * 2 - 1)
            px[x, y] = tuple(round(a[i] + (b[i] - a[i]) * u) for i in range(3))
    return small.resize((w, h), Image.BICUBIC).convert("RGBA")


def place(canvas, im, x, y, shadow):
    pad = 100
    mask = Image.new("L", (im.width + 2 * pad, im.height + 2 * pad), 0)
    mask.paste(im.getchannel("A").point(lambda a: a * shadow // 255), (pad, pad + 20))
    dark = Image.new("RGBA", mask.size, (0, 0, 0, 0))
    dark.putalpha(mask.filter(ImageFilter.GaussianBlur(34)))
    # Тень может выйти за холст, а alpha_composite отрицательных координат не принимает.
    layer = Image.new("RGBA", canvas.size, (0, 0, 0, 0))
    layer.paste(dark, (x - pad, y - pad))
    canvas.alpha_composite(layer)
    canvas.alpha_composite(im, (x, y))


def face(size, bold=False):
    font = ImageFont.truetype(FONT, size)
    font.set_variation_by_name("Bold" if bold else "Regular")
    return font


def report(path):
    print(path.relative_to(ROOT), f"{path.stat().st_size // 1024} KB")


def save(canvas, name):
    path = OUT / name
    canvas.convert("RGB").save(path, optimize=True)
    report(path)


def brand(canvas, theme, cy, size):
    font = face(round(size * 0.68), bold=True)
    d = ImageDraw.Draw(canvas)
    gap, after = round(size * 0.18), round(size * 0.34)
    width = 3 * size + 2 * gap + after + d.textlength("Tomo Lipu", font=font)
    x = round((canvas.width - width) / 2)
    for name in APPS:
        icon = Image.open(OUT / f"icon-{name.lower()}.png").convert("RGBA").resize((size, size), Image.LANCZOS)
        canvas.alpha_composite(icon, (x, cy - size // 2))
        x += size + gap
    d.text((x - gap + after, cy), "Tomo Lipu", font=font, fill=THEMES[theme]["text"], anchor="lm")


def hero(folder, theme):
    """Три окна внахлёст. Из того же холста 2:1 выходит картинка для ссылок на репозиторий."""
    t = THEMES[theme]
    w, h = 2400, 1200
    c = gradient(w, h, t["stops"])
    leko, pona, nimi = (window(folder / f"hero-{n}.png", s) for n, s in (("leko", 0.5), ("pona", 0.5), ("nimi", 0.58)))
    place(c, leko, 50, 190, t["shadow"])
    place(c, pona, w - 50 - pona.width, 190, t["shadow"])
    place(c, nimi, (w - nimi.width) // 2, 90, t["shadow"])
    brand(c, theme, h - 170, 128)
    save(c, f"hero-{theme}.png")
    if theme == "dark":
        save(c.resize((1280, 640), Image.LANCZOS), "social-dark.png")


def single(folder, name, theme):
    im = window(folder / f"{name}.png", 0.9)
    margin = 80
    c = gradient(im.width + 2 * margin, im.height + 2 * margin, TINTS[name][theme])
    place(c, im, margin, margin - 8, THEMES[theme]["shadow"])
    save(c, f"{name}-{theme}.png")


def features(folder, theme):
    t = THEMES[theme]
    cw, ch = 2 * CLOSEUP[0], 2 * CLOSEUP[1]
    margin, gap, caption = 80, 60, 84
    c = gradient(2 * cw + gap + 2 * margin, 2 * (ch + caption) + gap + 2 * margin - 20, t["stops"])
    font = face(34)
    for i, (scene, (x, y), text) in enumerate(FEATURES):
        im = lights(Image.open(folder / f"{scene}.png").convert("RGBA"))
        im = rounded(im.crop((2 * x, 2 * y, 2 * x + cw, 2 * y + ch)), 24)
        left, top = margin + i % 2 * (cw + gap), margin + i // 2 * (ch + caption + gap)
        place(c, im, left, top, t["shadow"])
        ImageDraw.Draw(c).text((left + cw / 2, top + ch + 52), text, font=font, fill=t["text"], anchor="mm")
    save(c, f"features-{theme}.png")


# --- Ролик ----------------------------------------------------------------------------------------

FPS = 20
# До этой секунды готовится окно, в ролик она не входит.
START = 1.5
# Квадратик первой задачи в режиме чтения.
CHECK = (120, 249)


def typing():
    """Новая заметка в Pona: ввод разметки, режим чтения, отметка задачи."""
    events, t = [tap(0.2, "new-doc"), tap(0.5, "hide-sidebar"), tap(0.9, x=300, y=180), away(1.2, 740, 200)], START + 0.5

    def write(text):
        nonlocal t
        events.append({"t": t, "type": "type", "text": text, "every": 0.05})
        t += 0.05 * len(text) + 0.15

    def enter(times=1):
        nonlocal t
        for _ in range(times):
            events.append({"t": t, "type": "key", "name": "Enter"})
            t += 0.12

    write("# Trip to Lisbon")
    enter(2)
    write("Four days, **one carry-on** each.")
    enter(2)
    write("- [ ] Good shoes")
    enter()
    write("Water")
    enter()
    write("Cash for the *434 bus*")
    t += 0.6
    events += [tap(t, "reading"), tap(t + 1.0, x=CHECK[0], y=CHECK[1]), away(t + 1.3, 740, 200)]
    return events, t + 3.0 - START


def demo(folder):
    events, seconds = typing()
    frames = folder / "demo"
    size = (760, 440)
    run("pona", folder, events, ["--size", f"{size[0]}x{size[1]}", "--fps", FPS, "--start", START, "--duration", f"{seconds:.2f}", "--out", frames])
    shots = sorted(frames.glob("*.png"))
    if not shots:
        sys.exit("Pona не нарисовала ролик. Закройте установленное приложение и повторите.")
    for theme in THEMES:
        ready = folder / f"demo-{theme}"
        ready.mkdir()
        margin, base = 48, None
        for i, shot in enumerate(shots):
            im = window(shot, 0.75)
            if base is None:
                base = gradient(im.width + 2 * margin, im.height + 2 * margin, TINTS["pona"][theme])
                place(base, im, margin, margin - 6, THEMES[theme]["shadow"])
            c = base.copy()
            c.alpha_composite(im, (margin, margin - 6))
            c.convert("RGB").save(ready / f"{i:04d}.png")
        out = OUT / f"demo-{theme}.gif"
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-framerate", str(FPS), "-i", ready / "%04d.png", "-lavfi",
                        "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle",
                        "-loop", "0", out], check=True)
        report(out)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    subprocess.run(["cargo", "build", "-p", "nimi", "-p", "leko", "-p", "pona", "-p", "fake-google"], cwd=ROOT, check=True)
    icons()
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        google = subprocess.Popen([TARGET / "debug" / "fake-google", str(GOOGLE_PORT)], stdout=subprocess.PIPE, text=True)
        try:
            # Адрес печатается, когда сервер уже слушает порт.
            google.stdout.readline()
            shoot(folder)
        finally:
            google.kill()
            google.wait()
        for theme in THEMES:
            hero(folder, theme)
            features(folder, theme)
            for name in TINTS:
                single(folder, name, theme)
        demo(folder)


if __name__ == "__main__":
    main()
