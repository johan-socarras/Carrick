"""Makes the package's pictures from packaging/icon-source.png, as icon.py
makes the other icons. Needs Pillow.   python assets.py <folder>
"""
import sys
from pathlib import Path

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from icon import drawing, square  # noqa: E402

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
art = drawing()
for name, size, inner in [("StoreLogo", 50, 50), ("Square44x44Logo", 44, 44), ("Square150x150Logo", 150, 100)]:
    tile = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    tile.alpha_composite(square(art, inner), ((size - inner) // 2,) * 2)
    tile.save(out / f"{name}.png", optimize=True)
wide = Image.new("RGBA", (310, 150), (0, 0, 0, 0))
wide.alpha_composite(square(art, 100), (105, 25))
wide.save(out / "Wide310x150Logo.png", optimize=True)
