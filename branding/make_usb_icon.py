"""USB Music icon: the mascot sleeve from icon-256.png with a USB stick instead of the disc."""
from PIL import Image, ImageDraw

src = Image.open("icon-256.png").convert("RGBA")
W = 256
out = Image.new("RGBA", (W, W), (0, 0, 0, 0))
d = ImageDraw.Draw(out)
# Stick body (behind the sleeve), connector pokes out on the right.
d.rounded_rectangle([120, 76, 222, 180], radius=16, fill=(37, 99, 175, 255), outline=(20, 55, 110, 255), width=4)
d.rounded_rectangle([180, 88, 214, 114], radius=8, fill=(70, 140, 220, 255))
d.rectangle([220, 98, 250, 158], fill=(200, 205, 212, 255), outline=(120, 125, 135, 255), width=3)
d.rectangle([228, 110, 236, 118], fill=(110, 115, 125, 255))
d.rectangle([228, 138, 236, 146], fill=(110, 115, 125, 255))
# Sleeve with the mascot on top (everything left of the old disc).
sleeve = src.crop((0, 0, 180, W))
out.alpha_composite(sleeve, (0, 0))
out.save("usb-icon-256.png")
out.save("usb-app.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
print("ok")
