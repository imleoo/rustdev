#!/usr/bin/env python3
"""Check Android backup policy in source; device migration requires a separate test."""
from pathlib import Path
from xml.etree import ElementTree


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def excludes_key(section):
    return section is not None and any(
        e.get("domain") == "file" and e.get("path") == "device.key"
        for e in section.findall("exclude")
    )


def main():
    src = Path(__file__).resolve().parents[1] / "apps/rd_app/android/app/src/main"
    app = ElementTree.parse(src / "AndroidManifest.xml").find("application")
    ns = "{http://schemas.android.com/apk/res/android}"
    require(app is not None, "Missing Android application declaration")
    require(app.get(ns + "allowBackup") == "false", "Android backups not disabled")
    resources = src / "res/xml"
    require(app.get(ns + "fullBackupContent") == "@xml/backup_rules", "Missing legacy backup rules")
    legacy = ElementTree.parse(resources / "backup_rules.xml").getroot()
    require(legacy.tag == "full-backup-content" and excludes_key(legacy), "Missing legacy key exclusion")
    require(app.get(ns + "dataExtractionRules") == "@xml/data_extraction_rules", "Missing Android 12+ rules")
    current = ElementTree.parse(resources / "data_extraction_rules.xml").getroot()
    require(current.tag == "data-extraction-rules", "Unexpected Android 12+ rules")
    for mode in ("cloud-backup", "device-transfer"):
        require(excludes_key(current.find(mode)), f"Missing key exclusion for {mode}")
    print("Android backup policy: legacy, cloud and device transfer exclusions present")


if __name__ == "__main__":
    main()
