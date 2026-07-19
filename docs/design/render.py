#!/usr/bin/env python3
"""Regenerate the offline render and the screens/*.png ground truth.

The Claude Design source (`Agent-Fleet-Overlay.dc.html`) needs the design
runtime (`support.js`) to render. This script expands that same template
statically -- same markup, same values -- so the result is inspectable in any
browser and screenshottable headlessly.

    python3 docs/design/render.py            # write rendered.html + build/*.html
    python3 docs/design/render.py --shots    # also drive headless Chrome

Values here are transcribed from the .dc.html. If the design changes, re-export
the .dc.html and update this file to match -- the .dc.html stays authoritative.
"""

import argparse
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
BUILD = HERE / "build"
SHOTS = HERE / "screens"

# --- tokens, verbatim from Agent-Fleet-Overlay.dc.html ------------------------

PAGE_BG = "oklch(0.13 0.008 260)"
PANEL_BG = "oklch(0.185 0.006 260)"
PANEL_BORDER = "oklch(0.31 0.012 260)"
HEADER_RULE = "oklch(0.27 0.01 260)"
ROW_RULE = "oklch(0.23 0.008 260)"
TEXT = "oklch(0.93 0.005 260)"
TEXT_STEP = "oklch(0.72 0.015 260)"
TEXT_DIM = "oklch(0.5 0.01 260)"
SEG_BORDER = "oklch(0.32 0.01 260)"
SEG_ON_BG = "oklch(0.34 0.012 260)"
SEG_ON_FG = "oklch(0.96 0.004 260)"
SPINNER_TRACK = "oklch(0.35 0.01 260)"
BADGE_FG = "oklch(0.85 0.14 25)"
BADGE_BG_SRC = "oklch(0.66 0.19 25)"

SHADOW = "0 22px 50px -20px rgba(0,0,0,.6)"
SANS = "'IBM Plex Sans',system-ui,sans-serif"
MONO = "'IBM Plex Mono',monospace"

# label, color, attention
STATES = {
    "busy":    ("Busy",    "oklch(0.76 0.11 165)", False),
    "idle":    ("Idle",    "oklch(0.6 0.01 260)",  False),
    "done":    ("Done",    "oklch(0.8 0.13 82)",   True),
    "blocked": ("Blocked", "oklch(0.66 0.19 25)",  True),
    "stalled": ("Stalled", "oklch(0.8 0.13 82)",   True),
    "failed":  ("Failed",  "oklch(0.62 0.2 25)",   True),
}

# The canonical four sessions from the design's `this.sessions`.
SESSIONS = [
    ("blocked", "api-gateway",       "Allow  rm -rf build/  ?",     "~/work/api-gateway",        "0:08"),
    ("done",    "docs-site",         "Finished · 12 files changed", "~/projects/docs-site",  "0:34"),
    ("stalled", "data-pipeline",     "Running test suite…",    "~/work/etl",                "4:02"),
    ("busy",    "claude-overlay-4f", "Refactoring focus subsystem", "~/projects/claude-overlay", "2:14"),
]

FONTS = (
    '<link rel="preconnect" href="https://fonts.googleapis.com">'
    '<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>'
    '<link href="https://fonts.googleapis.com/css2?'
    "family=IBM+Plex+Mono:wght@400;500;600&"
    'family=IBM+Plex+Sans:wght@400;500;600;700&display=swap" rel="stylesheet">'
)


def row(state, name, step, cwd, time, acked=False):
    label, color, attention = STATES[state]
    show_alert = attention and not acked
    is_busy = state == "busy"

    alert = ""
    if show_alert:
        alert = (
            f'<div style="position:absolute;inset:0;'
            f"background:color-mix(in oklch,{color} 9%,transparent);"
            f"box-shadow:inset 3px 0 0 {color},0 0 22px -8px {color};"
            f'pointer-events:none"></div>'
        )

    if is_busy:
        marker = (
            f'<div style="width:12px;height:12px;border-radius:50%;'
            f"border:2px solid {SPINNER_TRACK};border-top-color:{color};"
            f'transform:rotate(135deg)"></div>'
        )
    else:
        ring = ""
        if show_alert:
            ring = (
                f'<div style="position:absolute;inset:-2px;border-radius:50%;'
                f'border:1px solid {color};opacity:.5"></div>'
            )
        marker = (
            f'<div style="position:relative;width:12px;height:12px;display:flex;'
            f'align-items:center;justify-content:center">{ring}'
            f'<div style="width:9px;height:9px;border-radius:50%;'
            f'background:{color}"></div></div>'
        )

    return f"""  <div style="position:relative;padding:12px 16px;border-bottom:1px solid {ROW_RULE};cursor:pointer">
{alert}
    <div style="position:relative;display:flex;align-items:center;gap:11px">
      <div style="flex:none;width:12px;height:12px;display:flex;align-items:center;justify-content:center">{marker}</div>
      <div style="min-width:0;flex:1">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px">
          <span style="font-size:13px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis">{name}</span>
          <span style="flex:none;font-size:10px;font-weight:600;padding:2px 8px;border-radius:20px;color:{color};background:color-mix(in oklch,{color} 15%,transparent)">{label}</span>
        </div>
        <div style="font-family:{MONO};font-size:11px;color:{TEXT_STEP};margin-top:3px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis">{step}</div>
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:3px">
          <span style="font-family:{MONO};font-size:10.5px;color:{TEXT_DIM};white-space:nowrap;overflow:hidden;text-overflow:ellipsis">{cwd}</span>
          <span style="flex:none;font-family:{MONO};font-size:10.5px;color:{TEXT_DIM}">{time}</span>
        </div>
      </div>
    </div>
  </div>"""


def panel(rows, badge, edge="right"):
    def seg(side):
        if edge == side:
            return f"background:{SEG_ON_BG};color:{SEG_ON_FG}"
        return f"background:transparent;color:{TEXT_DIM}"

    badge_html = ""
    if badge > 0:
        badge_html = (
            f'<span style="font-size:10.5px;font-weight:600;font-family:{MONO};'
            f"padding:2px 8px;border-radius:20px;color:{BADGE_FG};"
            f'background:color-mix(in oklch,{BADGE_BG_SRC} 20%,transparent)">'
            f"{badge} need you</span>"
        )

    return f"""<div style="width:320px;background:{PANEL_BG};border:1px solid {PANEL_BORDER};border-radius:13px;overflow:hidden;color:{TEXT};box-shadow:{SHADOW}">
  <div style="display:flex;align-items:center;justify-content:space-between;padding:14px 16px;border-bottom:1px solid {HEADER_RULE}">
    <div style="display:flex;align-items:center;gap:9px">
      <span style="font-size:13px;font-weight:600">agent-fleet</span>
      {badge_html}
    </div>
    <div style="display:flex;border:1px solid {SEG_BORDER};border-radius:7px;overflow:hidden;font-family:{MONO};font-size:10px">
      <span style="padding:3px 8px;cursor:pointer;{seg('left')}">L</span>
      <span style="padding:3px 8px;cursor:pointer;{seg('right')}">R</span>
    </div>
  </div>
{rows}
</div>"""


def page(body, pad=48, gap=28):
    return f"""<!DOCTYPE html>
<html><head><meta charset="utf-8">{FONTS}<style>
body{{margin:0;min-height:100vh;background:{PAGE_BG};color:{TEXT};
font-family:{SANS};display:flex;align-items:center;justify-content:center;
gap:{gap}px;padding:{pad}px}}
.cap{{font-family:{MONO};font-size:10.5px;color:{TEXT_DIM};
text-align:center;margin-bottom:10px;letter-spacing:.04em}}
</style></head><body>{body}</body></html>"""


def labelled(caption, html):
    return f'<div><div class="cap">{caption}</div>{html}</div>'


def default_panel(acked=()):
    rows = "\n".join(row(*s, acked=(s[1] in acked)) for s in SESSIONS)
    badge = sum(
        1 for s in SESSIONS if STATES[s[0]][2] and s[1] not in acked
    )
    return panel(rows, badge)


def build():
    BUILD.mkdir(exist_ok=True)
    screens = {}

    # 1 — the canonical panel, nothing acknowledged
    screens["1-panel-default"] = page(default_panel())

    # 2 — every state once, for colour and label reference
    demo = [
        ("busy",    "api-gateway",   "Running test suite…",        "~/work/api-gateway",  "2:14"),
        ("idle",    "docs-site",     "—",                          "~/projects/docs-site", "1h"),
        ("done",    "data-pipeline", "Finished · 12 files changed", "~/work/etl",          "0:34"),
        ("blocked", "web-frontend",  "Allow  rm -rf build/  ?",         "~/work/web",          "0:08"),
        ("stalled", "batch-jobs",    "Running test suite…",        "~/work/batch",        "4:02"),
        ("failed",  "legacy-api",    "Process exited · code 1",    "~/work/legacy",       "12m"),
    ]
    screens["2-states"] = page(panel("\n".join(row(*d) for d in demo), 4))

    # 3 — the alert overlay, on and off, same rows
    screens["3-ack-compare"] = page(
        labelled("unacknowledged — 3 need you", default_panel())
        + labelled(
            "acknowledged — overlay cleared",
            default_panel(acked=("api-gateway", "docs-site", "data-pipeline")),
        )
    )

    # 4 — the quiet state: nothing wants you, no badge
    quiet = [
        ("busy", "api-gateway",       "Refactoring focus subsystem", "~/work/api-gateway",        "2:14"),
        ("idle", "docs-site",         "—",                      "~/projects/docs-site",      "1h"),
        ("idle", "data-pipeline",     "—",                      "~/work/etl",                "3h"),
        ("busy", "claude-overlay-4f", "Running test suite…",    "~/projects/claude-overlay", "0:22"),
    ]
    screens["4-quiet"] = page(panel("\n".join(row(*q) for q in quiet), 0))

    # 5 — the edge segmented control, both positions
    rows4 = "\n".join(row(*s) for s in SESSIONS)
    screens["5-edge-toggle"] = page(
        labelled("edge = left", panel(rows4, 3, edge="left"))
        + labelled("edge = right (default)", panel(rows4, 3, edge="right"))
    )

    for name, html in screens.items():
        (BUILD / f"{name}.html").write_text(html, encoding="utf-8")

    # The browsable offline render: every board on one page.
    combined = page(
        labelled("1 · default", default_panel())
        + labelled("2 · all states", panel("\n".join(row(*d) for d in demo), 4))
        + labelled("4 · quiet", panel("\n".join(row(*q) for q in quiet), 0)),
        pad=56,
        gap=32,
    )
    (HERE / "Agent-Fleet-Overlay.rendered.html").write_text(combined, encoding="utf-8")
    return list(screens)


def chrome():
    for c in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser"):
        if shutil.which(c):
            return c
    sys.exit("no chrome/chromium on PATH")


def crop_to_content(path, pad=72, thresh=3):
    """Trim the oversized viewport down to the panel plus a margin.

    The window is deliberately larger than any board so nothing clips; this
    then crops back to whatever differs from the page background, keeping the
    drop shadow (which fades into that background, hence the low threshold).
    """
    from PIL import Image, ImageChops

    im = Image.open(path).convert("RGB")
    bg = Image.new("RGB", im.size, im.getpixel((0, 0)))
    mask = ImageChops.difference(im, bg).convert("L").point(
        lambda p: 255 if p > thresh else 0
    )
    box = mask.getbbox()
    if not box:
        return im.size
    left, top, right, bottom = box
    box = (
        max(0, left - pad),
        max(0, top - pad),
        min(im.width, right + pad),
        min(im.height, bottom + pad),
    )
    im.crop(box).save(path)
    return box[2] - box[0], box[3] - box[1]


def shoot(names):
    SHOTS.mkdir(exist_ok=True)
    exe = chrome()
    for name in names:
        src = BUILD / f"{name}.html"
        out = SHOTS / f"{name}.png"
        # Oversized on purpose -- crop_to_content trims it afterwards.
        subprocess.run(
            [exe, "--headless", "--disable-gpu", "--hide-scrollbars",
             "--force-device-scale-factor=2",
             "--virtual-time-budget=4000", "--window-size=1200,900",
             f"--screenshot={out}", src.as_uri()],
            check=True, capture_output=True,
        )
        w, h = crop_to_content(out)
        print(f"  {out.relative_to(HERE.parent.parent)}  {w}x{h}")


# --- oklch -> sRGB, for the egui port ----------------------------------------

TOKENS = [
    ("page_bg",       PAGE_BG),
    ("panel_bg",      PANEL_BG),
    ("panel_border",  PANEL_BORDER),
    ("header_rule",   HEADER_RULE),
    ("row_rule",      ROW_RULE),
    ("row_hover",     "oklch(0.21 0.008 260)"),
    ("text",          TEXT),
    ("text_step",     TEXT_STEP),
    ("text_dim",      TEXT_DIM),
    ("seg_border",    SEG_BORDER),
    ("seg_on_bg",     SEG_ON_BG),
    ("seg_on_fg",     SEG_ON_FG),
    ("spinner_track", SPINNER_TRACK),
    ("badge_fg",      BADGE_FG),
    ("badge_src",     BADGE_BG_SRC),
    ("st_busy",       STATES["busy"][1]),
    ("st_idle",       STATES["idle"][1]),
    ("st_done",       STATES["done"][1]),
    ("st_blocked",    STATES["blocked"][1]),
    ("st_failed",     STATES["failed"][1]),
]


def oklch_to_srgb(css):
    """oklch(L C H) -> (r, g, b) as 0-255 ints."""
    import math

    L, C, H = (float(x) for x in css[css.index("(") + 1:css.index(")")].split())
    a, b = C * math.cos(math.radians(H)), C * math.sin(math.radians(H))

    l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3
    m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3
    s = (L - 0.0894841775 * a - 1.2914855480 * b) ** 3

    lin = (
        +4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    )

    def gamma(c):
        c = max(0.0, min(1.0, c))
        c = 12.92 * c if c <= 0.0031308 else 1.055 * (c ** (1 / 2.4)) - 0.055
        return round(c * 255)

    return tuple(gamma(c) for c in lin)


def tokens():
    """Print the sRGB table, and verify it against pixels Chrome actually drew.

    The conversion above is only useful if it agrees with the browser. This
    renders one solid swatch per token, samples each, and diffs.
    """
    from PIL import Image

    BUILD.mkdir(exist_ok=True)
    sw_h = 60
    blocks = "".join(
        f'<div style="width:200px;height:{sw_h}px;background:{css}"></div>'
        for _, css in TOKENS
    )
    swatch = (
        f'<!DOCTYPE html><html><head><meta charset="utf-8"></head>'
        f'<body style="margin:0;padding:0">{blocks}</body></html>'
    )
    src = BUILD / "_swatches.html"
    out = BUILD / "_swatches.png"
    src.write_text(swatch, encoding="utf-8")
    subprocess.run(
        [chrome(), "--headless", "--disable-gpu", "--hide-scrollbars",
         "--force-device-scale-factor=2", "--virtual-time-budget=2000",
         f"--window-size=200,{sw_h * len(TOKENS)}",
         f"--screenshot={out}", src.as_uri()],
        check=True, capture_output=True,
    )

    im = Image.open(out).convert("RGB")
    print(f"{'token':<14} {'oklch':<26} {'computed':<16} {'chrome':<16} ok")
    worst = 0
    for i, (name, css) in enumerate(TOKENS):
        got = oklch_to_srgb(css)
        px = im.getpixel((200, int((i + 0.5) * sw_h * 2)))
        delta = max(abs(a - b) for a, b in zip(got, px))
        worst = max(worst, delta)
        hexc = "#%02X%02X%02X" % got
        print(
            f"{name:<14} {css:<26} {hexc} {str(got):<16}"
            f" {'#%02X%02X%02X' % px} {'ok' if delta <= 1 else f'OFF BY {delta}'}"
        )
    print(f"\nworst channel delta vs Chrome: {worst}")
    return worst


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--shots", action="store_true", help="also run headless Chrome")
    ap.add_argument("--tokens", action="store_true", help="print + verify sRGB table")
    args = ap.parse_args()
    if args.tokens:
        sys.exit(1 if tokens() > 1 else 0)
    names = build()
    print(f"built {len(names)} boards + rendered.html")
    if args.shots:
        shoot(names)
