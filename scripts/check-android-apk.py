#!/usr/bin/env python3
"""Fail packaging if APK ABIs drift from the supported set or miss JNI engines."""
import sys
import zipfile

SUPPORTED_ABIS = {"arm64-v8a", "x86_64"}
REQUIRED_LIBS = {"libpdf_core_ffi.so", "libjnidispatch.so"}

with zipfile.ZipFile(sys.argv[1]) as apk:
    libs_by_abi: dict[str, set[str]] = {}
    for name in apk.namelist():
        if not name.startswith("lib/") or not name.endswith(".so"):
            continue
        parts = name.split("/")
        if len(parts) == 3:
            libs_by_abi.setdefault(parts[1], set()).add(parts[2])

    packaged_abis = set(libs_by_abi.keys())
    if packaged_abis != SUPPORTED_ABIS:
        raise SystemExit(
            f"APK packaged ABIs {sorted(packaged_abis)}, expected exactly {sorted(SUPPORTED_ABIS)}"
        )

    for abi in sorted(SUPPORTED_ABIS):
        missing = REQUIRED_LIBS - libs_by_abi.get(abi, set())
        if missing:
            raise SystemExit(f"APK ABI {abi} is missing required libraries: {sorted(missing)}")
        for lib in sorted(REQUIRED_LIBS):
            name = f"lib/{abi}/{lib}"
            info = apk.getinfo(name)
            if info.file_size == 0:
                raise SystemExit(f"Empty native library: {name}")
            with apk.open(name) as library:
                if library.read(4) != b"\x7fELF":
                    raise SystemExit(f"Invalid ELF native library: {name}")
            print(f"OK {name}: {info.file_size} bytes")
