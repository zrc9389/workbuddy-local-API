#!/usr/bin/env python3
"""Capture Android visual QA screenshots from the live AVD and inspect pixels."""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

from PIL import Image, ImageStat


ROOT = Path(__file__).resolve().parents[1]
VISUAL_QA = ROOT / "visual-qa"
AFTER = VISUAL_QA / "after"
REMOTE_SHOT = "/sdcard/wb_visual_qa.png"
REMOTE_DUMP = "/sdcard/wb_visual_qa.xml"
PACKAGE = "com.workbuddy.control"
ACTIVITY = f"{PACKAGE}/.MainActivity"
DEFAULT_SERIAL = "emulator-5554"


def run(args: list[str], timeout: float, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        args,
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
        check=False,
    )


def find_adb() -> Path | None:
    candidates: list[Path] = []
    for key in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        value = os.environ.get(key)
        if value:
            candidates.append(Path(value) / "platform-tools" / "adb.exe")
    candidates.extend(
        [
            ROOT / ".toolchain" / "android-sdk" / "platform-tools" / "adb.exe",
            Path(r"F:\computer\Antigravity-Codex\workspace\workbuddy-v4-android\.toolchain\android-sdk\platform-tools\adb.exe"),
        ]
    )
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


class Adb:
    def __init__(self, executable: Path, serial: str) -> None:
        self.executable = executable
        self.serial = serial
        self.env = os.environ.copy()
        self.env.setdefault("ANDROID_USER_HOME", str(ROOT / ".toolchain" / "android-user-home"))

    def call(self, *args: str, timeout: float = 20.0) -> subprocess.CompletedProcess[bytes]:
        return run([str(self.executable), "-s", self.serial, *args], timeout=timeout, env=self.env)

    def text(self, *args: str, timeout: float = 20.0) -> str:
        proc = self.call(*args, timeout=timeout)
        if proc.returncode != 0:
            raise RuntimeError(
                f"adb {' '.join(args)} failed ({proc.returncode}): "
                f"{proc.stderr.decode('utf-8', 'replace').strip()}"
            )
        return proc.stdout.decode("utf-8", "replace").strip()

    def wait_for_device(self, timeout: float = 5.0) -> bool:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            remaining = max(0.25, deadline - time.monotonic())
            try:
                proc = run([str(self.executable), "devices"], timeout=remaining, env=self.env)
            except subprocess.TimeoutExpired:
                return False
            if proc.returncode == 0:
                for line in proc.stdout.decode("utf-8", "replace").splitlines():
                    parts = line.split()
                    if len(parts) >= 2 and parts[0] == self.serial and parts[1] == "device":
                        return True
            time.sleep(0.15)
        return False

    def boot_completed(self, timeout: float = 5.0) -> bool:
        try:
            value = self.text("shell", "getprop", "sys.boot_completed", timeout=timeout)
        except (RuntimeError, subprocess.TimeoutExpired):
            return False
        return value.strip() == "1"

    def tap(self, x: int, y: int) -> None:
        self.text("shell", "input", "tap", str(int(x)), str(int(y)), timeout=10)

    def swipe(self, x1: int, y1: int, x2: int, y2: int, duration_ms: int = 700) -> None:
        self.text(
            "shell",
            "input",
            "swipe",
            str(int(x1)),
            str(int(y1)),
            str(int(x2)),
            str(int(y2)),
            str(int(duration_ms)),
            timeout=15,
        )

    def screenshot(self, destination: Path) -> None:
        self.text("shell", "screencap", "-p", REMOTE_SHOT, timeout=30)
        proc = self.call("pull", REMOTE_SHOT, str(destination), timeout=30)
        if proc.returncode != 0:
            raise RuntimeError(proc.stderr.decode("utf-8", "replace").strip())

    def window_xml(self) -> ET.Element | None:
        try:
            self.text("shell", "uiautomator", "dump", REMOTE_DUMP, timeout=15)
            payload = self.text("shell", "cat", REMOTE_DUMP, timeout=15)
        except (RuntimeError, subprocess.TimeoutExpired):
            return None
        payload = payload[payload.find("<?xml"):] if "<?xml" in payload else payload
        try:
            return ET.fromstring(payload)
        except ET.ParseError:
            return None


def bounds(node: ET.Element) -> tuple[int, int, int, int] | None:
    match = re.match(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", node.attrib.get("bounds", ""))
    if not match:
        return None
    return tuple(int(value) for value in match.groups())  # type: ignore[return-value]


def dump_nodes(root: ET.Element | None) -> list[ET.Element]:
    if root is None:
        return []
    return [node for node in root.iter("node") if bounds(node) is not None]


def node_center(node: ET.Element) -> tuple[int, int] | None:
    rect = bounds(node)
    if rect is None:
        return None
    left, top, right, bottom = rect
    return (left + right) // 2, (top + bottom) // 2


def find_node(
    root: ET.Element | None,
    *,
    text: str | None = None,
    desc: str | None = None,
    checkable: bool | None = None,
    index: int = 0,
) -> ET.Element | None:
    matches: list[ET.Element] = []
    for node in dump_nodes(root):
        node_text = node.attrib.get("text", "")
        node_desc = node.attrib.get("content-desc", "")
        if text is not None and text not in node_text:
            continue
        if desc is not None and desc not in node_desc:
            continue
        if checkable is not None and (node.attrib.get("checkable") == "true") != checkable:
            continue
        matches.append(node)
    if not matches:
        return None
    try:
        return matches[index]
    except IndexError:
        return None


def tap_desc(adb: Adb, desc: str, fallback: tuple[int, int] | None = None, index: int = 0) -> None:
    node = find_node(adb.window_xml(), desc=desc, index=index)
    center = node_center(node) if node is not None else None
    if center is None:
        if fallback is None:
            raise RuntimeError(f"Unable to locate accessibility node: {desc}")
        center = fallback
    adb.tap(*center)


def tap_text(adb: Adb, text: str, fallback: tuple[int, int] | None = None, index: int = 0) -> None:
    node = find_node(adb.window_xml(), text=text, index=index)
    center = node_center(node) if node is not None else None
    if center is None:
        if fallback is None:
            raise RuntimeError(f"Unable to locate text node: {text}")
        center = fallback
    adb.tap(*center)


def tap_switch_near(adb: Adb, title: str, fallback: tuple[int, int]) -> None:
    root = adb.window_xml()
    title_node = find_node(root, text=title)
    y = None
    if title_node is not None:
        center = node_center(title_node)
        if center is not None:
            y = center[1]
    candidates: list[ET.Element] = []
    for node in dump_nodes(root):
        if node.attrib.get("checkable") != "true":
            continue
        center = node_center(node)
        if center is None:
            continue
        if y is None or abs(center[1] - y) <= 90:
            candidates.append(node)
    if candidates:
        adb.tap(*node_center(max(candidates, key=lambda item: bounds(item)[2])) or fallback)  # type: ignore[arg-type]
        return
    adb.tap(*fallback)


def capture_flow(adb: Adb, apk: Path, reset: bool) -> None:
    if not apk.is_file():
        raise RuntimeError(f"APK not found: {apk}")
    proc = adb.call("install", "-r", str(apk), timeout=180)
    if proc.returncode != 0:
        raise RuntimeError(
            "APK install failed: " + proc.stdout.decode("utf-8", "replace") + proc.stderr.decode("utf-8", "replace")
        )
    if reset:
        adb.text("shell", "pm", "clear", PACKAGE, timeout=20)
    adb.text("shell", "am", "force-stop", PACKAGE, timeout=15)
    adb.text("shell", "am", "start", "-W", "-n", ACTIVITY, timeout=30)
    time.sleep(2.6)
    width, height = 1080, 2340
    screen = adb.text("shell", "wm", "size", timeout=10)
    match = re.search(r"(\d+)x(\d+)", screen)
    if match:
        width, height = int(match.group(1)), int(match.group(2))

    def shot(name: str) -> None:
        AFTER.mkdir(parents=True, exist_ok=True)
        adb.screenshot(AFTER / name)
        time.sleep(0.12)

    def tap(xf: float, yf: float) -> None:
        adb.tap(int(width * xf), int(height * yf))

    def tab(index: int) -> None:
        adb.tap(int(width * (0.154 + index * 0.2105)), int(height * 0.934))

    shot("01_overview_top_light.png")

    try:
        tap_text(adb, "\u4eca\u65e5\u79ef\u5206\u589e\u52a0", (int(width * 0.74), int(height * 0.42)))
    except RuntimeError:
        tap(0.74, 0.42)
    time.sleep(0.85)
    shot("11_tasks_detail_light.png")
    adb.text("shell", "input", "keyevent", "4", timeout=10)
    time.sleep(0.55)

    tap(0.50, 0.197)  # hero front/back
    time.sleep(0.50)
    tap(0.26, 0.655)  # requests front/back
    time.sleep(0.35)
    tap(0.74, 0.655)  # latency front/back
    time.sleep(0.55)
    shot("02_overview_toggled_light.png")

    adb.swipe(int(width * 0.5), int(height * 0.80), int(width * 0.5), int(height * 0.17), 900)
    time.sleep(0.85)
    try:
        tap_text(adb, "\u5408\u5e76\u65e5\u5fd7\u8d70\u52bf", (int(width * 0.50), int(height * 0.83)))
    except RuntimeError:
        tap(0.50, 0.83)
    time.sleep(0.75)
    shot("03_overview_bottom_light.png")

    try:
        tap_text(adb, "\u79ef\u5206\u7528\u91cf", (int(width * 0.50), int(height * 0.48)))
    except RuntimeError:
        tap(0.50, 0.48)
    time.sleep(0.75)
    shot("13_usage_detail_light.png")
    adb.text("shell", "input", "keyevent", "4", timeout=10)
    time.sleep(0.55)

    tab(1)
    time.sleep(0.75)
    shot("04_accounts_light.png")

    try:
        tap_text(adb, "\u4e3b\u8d26\u53f7 \u00b7 Alpha", (int(width * 0.50), int(height * 0.30)))
    except RuntimeError:
        tap(0.50, 0.30)
    time.sleep(0.85)
    shot("09_account_detail_light.png")

    try:
        tap_text(adb, "\u6539\u7ed1", (int(width * 0.87), int(height * 0.36)))
    except RuntimeError:
        tap(0.87, 0.36)
    time.sleep(0.85)
    shot("10_node_sheet_light.png")
    adb.text("shell", "input", "keyevent", "4", timeout=10)
    time.sleep(0.35)
    adb.text("shell", "input", "keyevent", "4", timeout=10)
    time.sleep(0.65)

    tab(2)
    time.sleep(0.75)
    shot("05_proxy_light.png")

    tab(3)
    time.sleep(0.75)
    shot("06_logs_light.png")

    try:
        tap_text(adb, "\u6a21\u578b o3", (int(width * 0.50), int(height * 0.25)))
    except RuntimeError:
        tap(0.50, 0.25)
    time.sleep(0.75)
    shot("12_log_detail_light.png")
    adb.text("shell", "input", "keyevent", "4", timeout=10)
    time.sleep(0.55)

    tap_desc(adb, "\u6253\u5f00\u8bbe\u7f6e", (int(width * 0.899), int(height * 0.069)))
    time.sleep(0.85)
    shot("07_settings_light.png")

    tap_switch_near(adb, "4 \u8272\u677f + \u6df1\u6d45\u8272", (int(width * 0.90), int(height * 0.255)))
    time.sleep(0.75)
    tap_desc(adb, "\u8fd4\u56de", (int(width * 0.063), int(height * 0.069)))
    time.sleep(0.65)
    tap_desc(adb, "\u5207\u6362\u5230\u6982\u89c8", (int(width * 0.154), int(height * 0.934)))
    time.sleep(0.85)
    shot("08_overview_dark.png")


def image_size(path: Path) -> tuple[int, int]:
    with Image.open(path) as image:
        return image.size


SCREEN_SPECS: dict[str, dict[str, object]] = {
    "01_overview_top_light.png": {
        "dark": False,
        "bg": (12, 1200),
        "cards": [(44, 235, 1036, 700), (44, 735, 530, 1200), (550, 735, 1036, 1200), (44, 1235, 530, 1700), (550, 1235, 1036, 1700)],
    },
    "02_overview_toggled_light.png": {
        "dark": False,
        "bg": (12, 1200),
        "cards": [(44, 235, 1036, 700), (44, 735, 530, 1200), (550, 735, 1036, 1200), (44, 1235, 530, 1700), (550, 1235, 1036, 1700)],
    },
    "03_overview_bottom_light.png": {
        "dark": False,
        "bg": (12, 500),
        "cards": [(44, 830, 1036, 1430), (44, 1470, 1036, 2040)],
    },
    "04_accounts_light.png": {
        "dark": False,
        "bg": (12, 760),
        "cards": [(56, 365, 1036, 465), (56, 537, 1036, 637)],
    },
    "05_proxy_light.png": {
        "dark": False,
        "bg": (12, 900),
        "cards": [(44, 420, 1036, 720)],
    },
    "06_logs_light.png": {
        "dark": False,
        "bg": (12, 700),
        "cards": [(44, 365, 1036, 555), (44, 580, 1036, 770)],
    },
    "07_settings_light.png": {
        "dark": False,
        "bg": (12, 1400),
        "cards": [(400, 245, 760, 432), (500, 481, 760, 670)],
        "nav": False,
    },
    "08_overview_dark.png": {
        "dark": True,
        "bg": (12, 1200),
        "cards": [(44, 235, 1036, 700), (44, 735, 530, 1200), (550, 735, 1036, 1200), (44, 1235, 530, 1700), (550, 1235, 1036, 1700)],
    },
    "09_account_detail_light.png": {
        "dark": False,
        "bg": (12, 700),
        "cards": [(44, 245, 1036, 760)],
        "nav": False,
    },
    "10_node_sheet_light.png": {
        "dark": False,
        "bg": (12, 180),
        "cards": [(44, 980, 1036, 2050)],
        "nav": False,
    },
    "11_tasks_detail_light.png": {
        "dark": False,
        "bg": (12, 1000),
        "cards": [(44, 245, 1036, 760), (44, 920, 1036, 1180)],
        "nav": False,
    },
    "12_log_detail_light.png": {
        "dark": False,
        "bg": (12, 1400),
        "cards": [(44, 245, 1036, 620), (44, 650, 1036, 860)],
        "nav": False,
    },
    "13_usage_detail_light.png": {
        "dark": False,
        "bg": (12, 1200),
        "cards": [(44, 245, 1036, 980)],
        "nav": False,
    },
}


def luminance(pixel: tuple[int, int, int]) -> float:
    return 0.2126 * pixel[0] + 0.7152 * pixel[1] + 0.0722 * pixel[2]


def sample_mean(image: Image.Image, box: tuple[int, int, int, int]) -> tuple[int, int, int]:
    crop = image.crop(box).convert("RGB")
    mean = ImageStat.Stat(crop).mean
    return tuple(int(round(value)) for value in mean)  # type: ignore[return-value]


def color_distance(left: tuple[int, int, int], right: tuple[int, int, int]) -> float:
    return sum((a - b) ** 2 for a, b in zip(left, right)) ** 0.5


def analyze_image(path: Path, spec: dict[str, object]) -> dict[str, object]:
    with Image.open(path) as source:
        image = source.convert("RGB")
    width, height = image.size
    gray = image.convert("L").resize((108, max(1, height // 20)))
    histogram = gray.histogram()
    total = sum(histogram)
    extreme = (sum(histogram[:6]) + sum(histogram[250:])) / total
    spread = max(index for index, count in enumerate(histogram) if count) - min(index for index, count in enumerate(histogram) if count)
    stddev = ImageStat.Stat(gray).stddev[0]

    bg_point = spec.get("bg", (12, height // 2))
    bg = sample_mean(image, (int(bg_point[0]), int(bg_point[1]), int(bg_point[0]) + 16, int(bg_point[1]) + 16))
    card_contrasts: list[float] = []
    for box in spec.get("cards", []):
        left, top, right, bottom = (int(value) for value in box)
        left, top = max(0, left), max(0, top)
        right, bottom = min(width - 1, right), min(height - 1, bottom)
        if right - left < 20 or bottom - top < 20:
            continue
        card = sample_mean(image, (left + 12, top + 12, right - 12, bottom - 12))
        card_contrasts.append(color_distance(card, bg))

    seam_scores: list[float] = []
    for box in spec.get("cards", []):
        left, top, right, bottom = (int(value) for value in box)
        left, top = max(0, left), max(0, top)
        right, bottom = min(width - 1, right), min(height - 1, bottom)
        if right - left < 120 or bottom - top < 100:
            continue
        row_scores: list[float] = []
        for fraction in (0.30, 0.50, 0.70):
            y = min(bottom - 1, max(top + 1, int(top + (bottom - top) * fraction)))
            score = 0.0
            for start, end in ((left + 8, min(right - 8, left + 92)), (max(left + 8, right - 92), right - 8)):
                previous = image.getpixel((start, y))
                for x in range(start + 1, end):
                    current = image.getpixel((x, y))
                    score = max(score, color_distance(current, previous))
                    previous = current
            row_scores.append(score)
        seam_scores.append(min(row_scores) if row_scores else 0.0)

    nav_ok = True
    nav_bbox = None
    nav_accent_bbox = None
    if spec.get("nav", True):
        nav_pixels = image.load()
        accent_points: list[tuple[int, int]] = []
        for y in range(int(height * 0.885), height - 6):
            for x in range(width):
                red, green, blue = nav_pixels[x, y]
                is_light_accent = (
                    not bool(spec["dark"])
                    and 95 <= red <= 215
                    and green >= 190
                    and blue >= 180
                    and green - red >= 38
                )
                is_dark_accent = (
                    bool(spec["dark"])
                    and red <= 52
                    and 48 <= green <= 115
                    and 44 <= blue <= 112
                    and green - red >= 18
                )
                if is_light_accent or is_dark_accent:
                    accent_points.append((x, y))
        remaining = set(accent_points)
        components: list[list[tuple[int, int]]] = []
        while remaining:
            seed = remaining.pop()
            stack = [seed]
            component = [seed]
            while stack:
                x, y = stack.pop()
                for neighbor in ((x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)):
                    if neighbor in remaining:
                        remaining.remove(neighbor)
                        stack.append(neighbor)
                        component.append(neighbor)
            components.append(component)
        if not components:
            nav_ok = False
        else:
            selected = max(components, key=len)
            accent_left = min(point[0] for point in selected)
            accent_right = max(point[0] for point in selected)
            accent_top = min(point[1] for point in selected)
            accent_bottom = max(point[1] for point in selected)
            nav_accent_bbox = [accent_left, accent_top, accent_right, accent_bottom]
            center_y = (accent_top + accent_bottom) // 2
            row_xs = [x for x in range(width) if color_distance(nav_pixels[x, center_y], bg) > 3.5]
            if row_xs:
                left, right = min(row_xs), max(row_xs)
                nav_bbox = [left, accent_top, right, accent_bottom]
            accent_width = accent_right - accent_left
            accent_height = accent_bottom - accent_top
            center_offset = abs((left + right) / 2 - width / 2) if row_xs else width
            nav_width = right - left if row_xs else 0
            nav_ok = (
                accent_width >= width * 0.12
                and accent_width <= width * 0.36
                and accent_height >= height * 0.035
                and accent_height <= height * 0.09
                and accent_top >= height * 0.89
                and accent_bottom <= height - 8
                and nav_width >= width * 0.85
                and left >= 0
                and right <= width - 1
                and center_offset <= width * 0.03
            )

    failures: list[str] = []
    if extreme > 0.985 or spread < 20 or stddev < 4.0:
        failures.append(f"blank/crash frame (extreme={extreme:.3f}, spread={spread}, std={stddev:.2f})")
    if not card_contrasts or min(card_contrasts) < 2.2:
        failures.append(f"card/background contrast too low ({card_contrasts})")
    if seam_scores and min(seam_scores) > 16.0:
        failures.append(f"possible inset rectangular seam ({seam_scores})")
    if not nav_ok:
        failures.append(f"floating navigation capsule incomplete (bbox={nav_bbox})")

    return {
        "size": [width, height],
        "background_rgb": list(bg),
        "card_contrast_rgb": [round(value, 2) for value in card_contrasts],
        "inset_edge_scores": [round(value, 2) for value in seam_scores],
        "extreme_ratio": round(extreme, 5),
        "luma_spread": spread,
        "luma_stddev": round(stddev, 3),
        "nav_bbox": list(nav_bbox) if nav_bbox else None,
        "nav_accent_bbox": list(nav_accent_bbox) if nav_accent_bbox else None,
        "failures": failures,
    }


def stitch(paths: list[Path], destination: Path) -> None:
    images = [Image.open(path).convert("RGB") for path in paths]
    width, height = images[0].size
    gap = 14
    sheet = Image.new("RGB", (width * 2 + gap * 3, height * 2 + gap * 3), (225, 232, 230))
    positions = [
        (gap, gap),
        (gap * 2 + width, gap),
        (gap, gap * 2 + height),
        (gap * 2 + width, gap * 2 + height),
    ]
    for image, position in zip(images, positions):
        sheet.paste(image, position)
    sheet.save(destination, "PNG", optimize=True)
    for image in images:
        image.close()
    sheet.close()


def evaluate_pixels() -> tuple[dict[str, object], bool]:
    report: dict[str, object] = {}
    failures: list[str] = []
    for name, spec in SCREEN_SPECS.items():
        path = AFTER / name
        if not path.is_file():
            failures.append(f"missing screenshot: {name}")
            continue
        result = analyze_image(path, spec)
        report[name] = result
        for failure in result["failures"]:  # type: ignore[union-attr]
            failures.append(f"{name}: {failure}")
    return {"screens": report, "failures": failures}, not failures


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--serial", default=DEFAULT_SERIAL)
    parser.add_argument("--apk", default=str(ROOT / "app" / "build" / "outputs" / "apk" / "debug" / "app-debug.apk"))
    parser.add_argument("--skip-install", action="store_true")
    parser.add_argument("--no-reset", action="store_true")
    args = parser.parse_args()

    adb_path = find_adb()
    if adb_path is None:
        print("ADB_SANDBOX_BLOCKED: adb executable not found")
        return 2
    adb = Adb(adb_path, args.serial)
    if not adb.wait_for_device(5.0):
        print(f"ADB_SANDBOX_BLOCKED: {args.serial} is not connected within 5 seconds")
        return 2
    if not adb.boot_completed(5.0):
        print(f"ADB_SANDBOX_BLOCKED: {args.serial} boot is not complete within 5 seconds")
        return 2

    AFTER.mkdir(parents=True, exist_ok=True)
    if args.skip_install:
        adb.text("shell", "am", "force-stop", PACKAGE, timeout=15)
        adb.text("shell", "am", "start", "-W", "-n", ACTIVITY, timeout=30)
        time.sleep(2.6)
    else:
        capture_flow(adb, Path(args.apk), reset=not args.no_reset)

    required = list(SCREEN_SPECS)
    missing_before = [name for name in required if not (AFTER / name).is_file()]
    if missing_before and args.skip_install:
        print("Unable to reuse existing screenshots; falling back to capture flow.")
        capture_flow(adb, Path(args.apk), reset=not args.no_reset)

    sheet1 = VISUAL_QA / "sheet_1_overview.png"
    sheet2 = VISUAL_QA / "sheet_2_tabs.png"
    sheet3 = VISUAL_QA / "sheet_3_account_detail.png"
    stitch([AFTER / name for name in ("01_overview_top_light.png", "02_overview_toggled_light.png", "03_overview_bottom_light.png", "08_overview_dark.png")], sheet1)
    stitch([AFTER / name for name in ("04_accounts_light.png", "05_proxy_light.png", "06_logs_light.png", "07_settings_light.png")], sheet2)
    stitch([AFTER / name for name in ("09_account_detail_light.png", "10_node_sheet_light.png", "11_tasks_detail_light.png", "12_log_detail_light.png")], sheet3)

    report, passed = evaluate_pixels()
    report["sheets"] = [str(sheet1), str(sheet2), str(sheet3)]
    report_path = AFTER / "pixel_report.json"
    report_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    for name, result in report["screens"].items():  # type: ignore[union-attr]
        status = "PASS" if not result["failures"] else "FAIL"
        print(f"PIXEL {status} {name}: contrast={result['card_contrast_rgb']} nav={result['nav_bbox']}")
    print(f"PIXEL_REPORT {report_path}")
    if passed:
        print("PIXEL_QA_PASS")
        return 0
    print("PIXEL_QA_FAIL")
    for failure in report["failures"]:  # type: ignore[index]
        print(f"  - {failure}")
    return 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except subprocess.TimeoutExpired as exc:
        print(f"ADB_SANDBOX_BLOCKED: adb command timed out: {exc}")
        raise SystemExit(2)
    except Exception as exc:  # pragma: no cover - command-line failure path
        print(f"VISUAL_QA_ERROR: {exc}")
        raise SystemExit(3)
