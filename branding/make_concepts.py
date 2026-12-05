"""Generate the three disc-logo concepts as self-contained SVGs (mascot art embedded)."""
import base64, io
from PIL import Image

ART = Image.open("mascot-cutout.png").convert("RGBA")  # 967 x 1058
AW, AH = ART.size
INK = "#141414"
GREEN = "#50DF3F"      # hair highlight
GREEN_DK = "#0A8E44"   # hair shadow


def b64(img):
    buf = io.BytesIO()
    img.save(buf, "PNG", optimize=True)
    return "data:image/png;base64," + base64.b64encode(buf.getvalue()).decode()


FULL = b64(ART.resize((AW // 2, AH // 2), Image.LANCZOS))


def circ(cx, cy, r):
    return f"M{cx - r},{cy}a{r},{r} 0 1 0 {2 * r},0a{r},{r} 0 1 0 {-2 * r},0Z"


DEFS = f"""
  <radialGradient id="silver" cx="50%" cy="45%" r="60%">
    <stop offset="0" stop-color="#FFFFFF"/><stop offset="0.6" stop-color="#E6ECF1"/><stop offset="1" stop-color="#BCC6CF"/>
  </radialGradient>
  <linearGradient id="rainbow" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0" stop-color="#FF6FB5"/><stop offset="0.3" stop-color="#FFD75E"/>
    <stop offset="0.55" stop-color="#7CF29A"/><stop offset="0.8" stop-color="#6FC8FF"/><stop offset="1" stop-color="#B58CFF"/>
  </linearGradient>
"""


def disc(cx, cy, r, hub=True, hole=True, ink_w=5):
    """A shiny CD: silver face, rainbow sheen wedges, data rings, clamp hub and real hole."""
    hole_r = r * 0.11
    face = circ(cx, cy, r) + (circ(cx, cy, hole_r) if hole else "")
    # two sheen wedges (opposite quadrants), like light catching a CD
    import math
    def wedge(a0, a1):
        p0 = (cx + r * math.cos(math.radians(a0)), cy + r * math.sin(math.radians(a0)))
        p1 = (cx + r * math.cos(math.radians(a1)), cy + r * math.sin(math.radians(a1)))
        return f"M{cx},{cy}L{p0[0]:.2f},{p0[1]:.2f}A{r},{r} 0 0 1 {p1[0]:.2f},{p1[1]:.2f}Z"
    s = [f'<path d="{face}" fill="url(#silver)" fill-rule="evenodd"/>']
    s.append(f'<clipPath id="dc{cx}{cy}"><path d="{face}" clip-rule="evenodd"/></clipPath>')
    s.append(f'<g clip-path="url(#dc{cx}{cy})" opacity="0.55">'
             f'<path d="{wedge(-150, -95)}" fill="url(#rainbow)"/><path d="{wedge(30, 85)}" fill="url(#rainbow)"/></g>')
    for k in (0.62, 0.86):
        s.append(f'<circle cx="{cx}" cy="{cy}" r="{r * k:.2f}" fill="none" stroke="#FFFFFF" stroke-opacity="0.7" stroke-width="{r * 0.012:.2f}"/>')
    if hub:
        s.append(f'<path d="{circ(cx, cy, r * 0.3) + (circ(cx, cy, hole_r) if hole else "")}" fill="#D3DBE2" fill-rule="evenodd" stroke="{INK}" stroke-width="{ink_w * 0.6:.2f}"/>')
    s.append(f'<circle cx="{cx}" cy="{cy}" r="{r}" fill="none" stroke="{INK}" stroke-width="{ink_w}"/>')
    if hole:
        s.append(f'<circle cx="{cx}" cy="{cy}" r="{hole_r:.2f}" fill="none" stroke="{INK}" stroke-width="{ink_w * 0.6:.2f}"/>')
    return "\n  ".join(s)


def svg(body, w=256, h=256):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w * 2}" height="{h * 2}">'
            f"<defs>{DEFS}</defs>\n  {body}\n</svg>\n")


def art(x, y, height, href=FULL):
    w = height * AW / AH
    return f'<image href="{href}" x="{x:.2f}" y="{y:.2f}" width="{w:.2f}" height="{height:.2f}"/>'


# A - Pop-out: she stands in front of the disc and breaks out of its rim.
a = svg(disc(100, 112, 96) + "\n  " + art(70, 46, 208))

# B - Hub portrait: her face is the disc's centre label.
face_box = (350, 60, 967, 677)  # head, hair and bow, from the cutout
face = ART.crop(face_box).resize((400, 400), Image.LANCZOS)
FACE = b64(face)
b_body = disc(128, 128, 120, hub=False, hole=False) + f"""
  <clipPath id="lbl"><circle cx="128" cy="128" r="66"/></clipPath>
  <circle cx="128" cy="128" r="66" fill="{GREEN}"/>
  <image href="{FACE}" x="58" y="54" width="146" height="146" clip-path="url(#lbl)"/>
  <circle cx="128" cy="128" r="66" fill="none" stroke="{INK}" stroke-width="5"/>"""
b = svg(b_body)

# C - Sleeve: her art is the CD cover, the disc slides out the side.
c_body = disc(170, 128, 82, ink_w=5) + f"""
  <clipPath id="slv"><rect x="10" y="44" width="168" height="168" rx="10"/></clipPath>
  <rect x="10" y="44" width="168" height="168" rx="10" fill="{GREEN}"/>
  <circle cx="94" cy="128" r="70" fill="#FFFFFF" fill-opacity="0.25" clip-path="url(#slv)"/>
  <g clip-path="url(#slv)">{art(4, 52, 172)}</g>
  <rect x="10" y="44" width="168" height="168" rx="10" fill="none" stroke="{INK}" stroke-width="5"/>"""
c = svg(c_body)

for name, s in [("concept-a-popout", a), ("concept-b-hub", b), ("concept-c-sleeve", c)]:
    open(f"{name}.svg", "w", encoding="utf8").write(s)
    print("wrote", name)
