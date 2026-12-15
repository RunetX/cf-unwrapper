#!/usr/bin/env python3
"""Deterministic public-source boundary audit; no external files or corpus required."""
import hashlib
import json
from pathlib import Path
import re
import tomllib

ROOT = Path(__file__).resolve().parents[1]
LIB = ROOT / "crates/cf-unwrapper"

def audit():
    inventory = json.loads((ROOT / "docs/source-inventory.json").read_text(encoding="utf-8"))
    expected = {entry["path"] for entry in inventory["files"]}
    actual = {p.relative_to(ROOT).as_posix() for base in [LIB / "src", LIB / "formats"] for p in base.rglob("*") if p.is_file()}
    assert actual == expected, f"source allowlist changed: {actual ^ expected}"
    for entry in inventory["files"]:
        p = ROOT / entry["path"]
        if p.suffix != ".rs":
            assert hashlib.sha256(p.read_bytes()).hexdigest() == entry["sha256"], f"review embedded asset change: {p.name}"
    fixtures = inventory.get("test_fixtures", [])
    fixture_paths = {e["path"] for e in fixtures}
    actual_fixtures = {p.relative_to(ROOT).as_posix() for p in (LIB / "tests/fixtures").rglob("*") if p.is_file()}
    assert actual_fixtures == fixture_paths, f"fixture allowlist changed: {actual_fixtures ^ fixture_paths}"
    for entry in fixtures:
        data = (ROOT / entry["path"]).read_bytes()
        # Existing text fixtures follow Git's checkout line-ending conversion;
        # byte-preserved CFE fixtures deliberately have no normalization marker.
        if entry.get("line_endings") == "lf":
            data = data.replace(b"\r\n", b"\n")
        assert hashlib.sha256(data).hexdigest() == entry["sha256"], f"review synthetic fixture change: {entry['path']}"
    for p in ROOT.glob("crates/**/*.rs"):
        text = p.read_text(encoding="utf-8-sig")
        assert not re.search(r"\b[A-Z]:[\\/]", text), f"machine path: {p}"
        assert not re.search(r"(?:crate|cf_unwrapper)::(?:bsl|platform|debugger|highlight)\b", text), f"excluded module: {p}"
        for ref in re.findall(r'include_(?:str|bytes)!\(\s*"([^"]+)"', text):
            asset = (p.parent / ref).resolve()
            assert asset.is_relative_to(LIB.resolve()) and asset.is_file(), f"external/missing include: {p}: {ref}"
        if "#[cfg(test)]" in text:
            tests = text.split("#[cfg(test)]", 1)[1]
            assert "std::env::var(" not in tests and "std::env::var_os(" not in tests, f"environment-gated tests: {p}"
    lib = tomllib.loads((LIB / "Cargo.toml").read_text(encoding="utf-8"))
    cli = tomllib.loads((ROOT / "crates/cf-unwrapper-cli/Cargo.toml").read_text(encoding="utf-8"))
    assert lib["dependencies"] == {
        "flate2": "1.1",
        "libz-sys": {"version": "1.1", "default-features": False, "features": ["static", "libc"]},
        "serde_json": "1",
        "sha2": "0.10",
    }
    assert set(cli["dependencies"]) == {"cf-unwrapper"}
    assert cli["dependencies"]["cf-unwrapper"]["path"] == "../cf-unwrapper"
    forbidden = {"platform", "bsl", "debugger", "highlight"}
    assert not forbidden.intersection(p.name for p in (LIB / "src").iterdir())
    assert (ROOT / "LICENSE").read_bytes() == (LIB / "LICENSE").read_bytes()
    notice = (LIB / "licenses/onec_dtools-MIT.txt").read_bytes().replace(b"\r\n", b"\n")
    assert hashlib.sha256(notice).hexdigest() == "1be2d2ecf61bb105a4bd4eb3529eb4855bbba4987c8871aeebccc1d05fc454c6", "onec_dtools MIT notice changed"
    print(f"audit: {len(expected)} source/asset allowlist entries, includes and dependency boundary OK")

if __name__ == "__main__":
    audit()
