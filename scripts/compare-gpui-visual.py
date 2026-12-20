#!/usr/bin/env python3
"""Compare real native/Vue captures in CSS coordinates and a shared sRGB space."""

import argparse
import io
import json
from pathlib import Path

from PIL import Image, ImageChops, ImageCms


def srgb_image(path):
    image = Image.open(path)
    image.load()
    profile = image.info.get("icc_profile")
    profile_name = "untagged (assumed sRGB)"
    if profile:
        source = ImageCms.ImageCmsProfile(io.BytesIO(profile))
        profile_name = ImageCms.getProfileName(source).strip()
        image = ImageCms.profileToProfile(
            image, source, ImageCms.createProfile("sRGB"), outputMode="RGB"
        )
    else:
        image = image.convert("RGB")
    return image, profile_name


def region(value):
    try:
        name, coordinates = value.split(":", 1)
        x, y, width, height = map(int, coordinates.split(","))
    except ValueError as error:
        raise argparse.ArgumentTypeError("use name:x,y,width,height") from error
    if not name or Path(name).name != name or min(x, y) < 0 or min(width, height) <= 0:
        raise argparse.ArgumentTypeError("use a simple name and a positive CSS rectangle")
    return name, (x, y, x + width, y + height)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--reference-dpr", type=float, default=1.0)
    parser.add_argument("--native-dpr", type=float, default=2.0)
    parser.add_argument("--region", type=region, action="append", default=[])
    args = parser.parse_args()
    if min(args.reference_dpr, args.native_dpr) <= 0:
        parser.error("DPR must be positive")
    reference, reference_profile = srgb_image(args.reference)
    native, native_profile = srgb_image(args.native)
    logical_reference = tuple(round(value / args.reference_dpr) for value in reference.size)
    logical_native = tuple(round(value / args.native_dpr) for value in native.size)
    if logical_reference != logical_native:
        parser.error(f"CSS viewports differ: reference {logical_reference}, native {logical_native}")
    inputs = {args.reference.resolve(), args.native.resolve()}
    args.output_dir.mkdir(parents=True, exist_ok=True)
    for filename in ["reference-srgb.png", "native-srgb.png", "difference-x5.png", "overlay.png"]:
        if (args.output_dir / filename).resolve() in inputs:
            parser.error("derived captures must not overwrite an input")
    reference = reference.resize(logical_reference, Image.Resampling.LANCZOS)
    native = native.resize(logical_native, Image.Resampling.LANCZOS)
    difference = ImageChops.difference(reference, native).point(lambda value: min(255, value * 5))
    images = {
        "reference-srgb": reference,
        "native-srgb": native,
        "difference-x5": difference,
        "overlay": Image.blend(reference, native, 0.5),
    }
    for name, image in images.items():
        image.save(args.output_dir / f"{name}.png")
    for name, bounds in args.region:
        if bounds[2] > logical_reference[0] or bounds[3] > logical_reference[1]:
            parser.error(f"region {name!r} exceeds the CSS viewport")
        for kind, image in images.items():
            output = args.output_dir / f"{name}-{kind}.png"
            if output.resolve() in inputs:
                parser.error("a crop must not overwrite an input")
            image.crop(bounds).save(output)
    metadata = {
        "reference": str(args.reference.resolve()),
        "native": str(args.native.resolve()),
        "referenceDpr": args.reference_dpr,
        "nativeDpr": args.native_dpr,
        "logicalViewport": list(logical_reference),
        "referenceProfile": reference_profile,
        "nativeProfile": native_profile,
        "comparisonProfile": "sRGB",
        "resampling": "Lanczos to CSS coordinates; original captures remain unchanged",
        "regions": [{"name": name, "bounds": list(bounds)} for name, bounds in args.region],
        "note": "Inspect geometry, text, surfaces and states separately; no whole-image completion score.",
    }
    (args.output_dir / "comparison.json").write_text(json.dumps(metadata, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps(metadata, ensure_ascii=False))


if __name__ == "__main__":
    main()
