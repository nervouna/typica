#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
  printf 'usage: %s path/to/Typica.app\n' "$0" >&2
  exit 2
fi

source_dir="$(CDPATH= cd -- "$(dirname "$0")/../MacResources" && pwd)"
contents_dir="$1/Contents"
resource_dir="$contents_dir/Resources"
plist="$contents_dir/Info.plist"

mkdir -p "$resource_dir"
for name in Typica.icns CoffeeSprig.webp TypicaMark.svg; do
  cp -X "$source_dir/$name" "$resource_dir/$name"
done

for localization in "$source_dir"/*.lproj; do
  for table in "$localization"/*.strings "$localization"/*.stringsdict; do
    if [ -f "$table" ]; then
      destination="$resource_dir/${localization##*/}"
      mkdir -p "$destination"
      cp -X "$table" "$destination/"
    fi
  done
done

if [ ! -e "$plist" ]; then
  plutil -create xml1 "$plist"
fi
plutil -replace CFBundleIconFile -string Typica.icns "$plist"
plutil -replace CFBundleDevelopmentRegion -string en "$plist"
plutil -replace CFBundleLocalizations -json '["en", "zh-Hans"]' "$plist"
