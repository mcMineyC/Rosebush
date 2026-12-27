#!/bin/sh
# Makes dist/apps.zip and dist/rosebush-apps.deb with the zip files of all apps in examples/apps. The second needs dpkg-deb.
set -eu
cd "$(dirname "$0")/.."
root=target/apps-deb
zips="$root/usr/share/rosebush/apps"
rm -rf "$root"
mkdir -p "$root/DEBIAN" "$zips" "$root/usr/share/doc/rosebush-apps" dist
for app in examples/apps/*/; do
    python3 scripts/pack_app.py "${app%/}" "$zips"
done
rm -f dist/apps.zip
zip -q -X -j dist/apps.zip "$zips"/*.zip
{ echo "Rosebush: https://github.com/mcMineyC/Rosebush"; echo; cat assets/MaterialSymbols-LICENSE.txt; } > "$root/usr/share/doc/rosebush-apps/copyright"
install -m 755 packaging/debian-apps/postinst "$root/DEBIAN/"
cat > "$root/DEBIAN/control" <<END
Package: rosebush-apps
Version: $(packaging/version.sh)
Architecture: all
Maintainer: mcMineyC <mcMineyC@users.noreply.github.com>
Section: misc
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: rosebush, python3, ffmpeg
Homepage: https://github.com/mcMineyC/Rosebush
Description: Apps for the Rosebush smart display
 An alarm clock, Frigate cameras, a photo frame for Immich, a LocalSend
 receiver and an example that waters a plant. Each has to be allowed in
 Settings, Apps on the display before it runs.
END
dpkg-deb --root-owner-group --build "$root" dist/rosebush-apps.deb
