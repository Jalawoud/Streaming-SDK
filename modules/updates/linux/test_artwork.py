"""Run each finished installer scene headlessly at Windows hero size."""
import argparse
import hashlib
import importlib
from pathlib import Path
import sys
import zipfile

import cairo


def render(archive):
    with zipfile.ZipFile(archive) as bundle:
        data = bundle.read("landscape")
    sys.path.insert(0, str(archive.resolve()))
    try:
        import wizard  # Loads GTK bindings in the same order as Setup.
        scene = importlib.import_module("scene").Scene(data)
        def frame(seconds, stage):
            surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, 389, 630)
            scene.draw(cairo.Context(surface), 389, 630, seconds, scene.positions[stage])
            return hashlib.sha256(surface.get_data()).digest()
        assert frame(0, 0) != frame(1.1, 0)
        if len(set(scene.positions)) == 1:
            assert frame(2, 0) == frame(2, 1) == frame(2, 2)
            assert frame(None, 0) == frame(None, 2)
        else:
            assert frame(2, 0) != frame(2, 2)
        assert frame(None, 1) == frame(None, 1)
        assert scene.ease(0) == 0 and scene.ease(1) == 1
        print(archive.name, "motion and transitions OK", hashlib.sha256(data).hexdigest())
    finally:
        sys.path.pop(0)
        sys.modules.pop("scene", None)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installers", type=Path, nargs="+")
    for path in parser.parse_args().installers:
        render(path)
