"""The tiling E2E harness: `tile_e2e.py` runs it, and the other fixture E2E tests
(close, opacity, shadow) take its paths and window reads from here."""

from .geometry import AREA_H, AREA_W, BORDER, MARGIN, natural
from .harness import (BUNDLE, CF, CG, CONFIG, FIXTURE, LOOK_S, MEGURIWM, SETTLE_S, SKY, STATE,
                      Lines, bounds, debug_windows, owner, shown_elsewhere, transform)

__all__ = [
    "AREA_H", "AREA_W", "BORDER", "BUNDLE", "CF", "CG", "CONFIG", "FIXTURE", "LOOK_S",
    "MARGIN", "MEGURIWM", "SETTLE_S", "SKY", "STATE", "Lines", "bounds", "debug_windows",
    "natural", "owner", "shown_elsewhere", "transform",
]
