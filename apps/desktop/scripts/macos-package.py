"""Read the built universal bundle. No launch, installation or registration."""
from pathlib import Path
import plistlib
import subprocess
import sys


def require(condition, message):
    if not condition:
        raise SystemExit(f"Invalid macOS package. {message}")


def inspect(bundle):
    contents = bundle / "Contents"
    with (contents / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    identifier = "io.github.robbyv2.rchat"
    require(info.get("CFBundleIdentifier") == identifier, "Unexpected app identifier.")
    require(info.get("CFBundleExecutable") == "rchat", "Unexpected executable.")
    binary = contents / "MacOS" / "rchat"
    subprocess.run(["lipo", str(binary), "-verify_arch", "arm64", "x86_64"], check=True)
    icon = Path(info.get("CFBundleIconFile", ""))
    require(icon.name and icon.parent == Path("."), "Missing bundle icon.")
    require((contents / "Resources" / icon.with_suffix(".icns")).is_file(), "Missing icon file.")
    for device in ("Camera", "Microphone"):
        require(info.get(f"NS{device}UsageDescription", "").strip(), f"Missing {device} purpose.")
    schemes = {
        scheme for entry in info.get("CFBundleURLTypes", [])
        for scheme in entry.get("CFBundleURLSchemes", [])
    }
    require(schemes == {"rchat"}, "Unexpected URL handlers.")
    export = identifier + ".export"
    viewers = [
        entry for entry in info.get("CFBundleDocumentTypes", [])
        if export in entry.get("LSItemContentTypes", [])
    ]
    require(len(viewers) == 1 and viewers[0].get("CFBundleTypeRole") == "Viewer",
            "Missing settings export viewer.")
    types = [
        entry for entry in info.get("UTExportedTypeDeclarations", [])
        if entry.get("UTTypeIdentifier") == export
    ]
    require(len(types) == 1, "Missing settings export declaration.")
    tags = types[0].get("UTTypeTagSpecification", {})
    require(tags.get("public.filename-extension") == ["rchat"], "Invalid extension.")
    require(tags.get("public.mime-type") == "application/x-rchat", "Invalid MIME type.")


if __name__ == "__main__":
    inspect(Path(sys.argv[1]))
