"""Bounded randomized taps using the ZXTouch touch transport only."""

import math
import random
import time
from dataclasses import dataclass

from .touchtypes import TOUCH_DOWN, TOUCH_UP


@dataclass(frozen=True)
class TapSample:
    x: float
    y: float
    hold_seconds: float


class RandomTouch:
    """Tap within a supplied live target box; never retry a touch request.

    Boxes expose x/y/width/height in ZXTouch screen pixels. The default inset
    excludes the outer 20% on each side. Hold duration is sampled per tap;
    network and scheduling latency can make the observed duration longer.
    """

    def __init__(self, device, *, rng=None, inset=0.2):
        if not math.isfinite(inset) or not 0 <= inset < 0.5:
            raise ValueError("inset must be finite and in [0, 0.5)")
        self.device = device
        self.rng = rng if rng is not None else random.Random()
        self.inset = inset

    def sample_box(self, box) -> TapSample:
        x, y, width, height = box.x, box.y, box.width, box.height
        if (not all(math.isfinite(v) for v in (x, y, width, height, x + width, y + height))
                or x < 0 or y < 0 or width <= 0 or height <= 0):
            raise ValueError("Target box must have finite nonnegative origin and positive size")
        return TapSample(
            self.rng.uniform(x + width * self.inset, x + width * (1 - self.inset)),
            self.rng.uniform(y + height * self.inset, y + height * (1 - self.inset)),
            self.rng.uniform(0.1, 0.2),
        )
    def tap_box(self, box) -> TapSample:
        sample = self.sample_box(box)
        self.device.touch(TOUCH_DOWN, 1, sample.x, sample.y)
        try:
            time.sleep(sample.hold_seconds)
        finally:
            self.device.touch(TOUCH_UP, 1, sample.x, sample.y)
        return sample
