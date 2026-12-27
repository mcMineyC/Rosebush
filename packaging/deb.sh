#!/bin/sh
# Makes dist/rosebush.deb from target/release, on the kind of system that it is for.
# Build before: cargo build --release -p rosebud -p rosebush --no-default-features --features kiosk
set -eu
cd "$(dirname "$0")/.."
root=target/deb
rm -rf "$root"
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/sbin" "$root/usr/lib/systemd/system" "$root/usr/share/doc/rosebush" target/shlibs/debian dist
install -m 755 target/release/rosebud target/release/rosebush "$root/usr/bin/"
install -m 755 packaging/debian/rosebush-configure "$root/usr/sbin/"
for name in rosebud rosebush; do
    # The groups come from the account, see postinst.
    sed -e 's/__USER__/rosebush/' -e '/__GROUPS__/d' -e '/^# audio, and those/d' -e 's|/usr/local/bin|/usr/bin|' \
        -e '/^ExecStart=/i Environment=HOME=/var/lib/rosebush XDG_DATA_HOME=/var/lib' "deploy/$name.service" > "$root/usr/lib/systemd/system/$name.service"
done
{
    echo "Rosebush: https://github.com/mcMineyC/Rosebush"
    for file in assets/MaterialSymbols-LICENSE.txt assets/Roboto-OFL.txt assets/icons/MaterialDesignIcons-LICENSE.txt assets/voice/README.md assets/voice/wakewords/LICENSE.txt material-1.1.0/LICENSE.md; do
        printf '\n==== %s\n\n' "$file"
        cat "$file"
    done
} > "$root/usr/share/doc/rosebush/copyright"
install -m 755 packaging/debian/preinst packaging/debian/postinst packaging/debian/prerm packaging/debian/postrm "$root/DEBIAN/"

# dpkg-shlibdeps finds the packages of the linked libraries, but wants a source package.
printf 'Source: rosebush\n\nPackage: rosebush\nArchitecture: any\n' > target/shlibs/debian/control
binaries="$PWD/$root/usr/bin"
libraries=$(cd target/shlibs && dpkg-shlibdeps -O "$binaries/rosebud" "$binaries/rosebush" | sed -n 's/^shlibs:Depends=//p')
[ -n "$libraries" ]
cat > "$root/DEBIAN/control" <<END
Package: rosebush
Version: $(packaging/version.sh)
Architecture: $(dpkg --print-architecture)
Maintainer: mcMineyC <mcMineyC@users.noreply.github.com>
Section: misc
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $libraries, adduser, systemd, libegl1, libgles2, libgl1-mesa-dri, xkb-data, python3, ffmpeg
Homepage: https://github.com/mcMineyC/Rosebush
Description: Smart display for Home Assistant
 Rosebush turns a Raspberry Pi with a touch screen into a smart display with
 voice, music, notifications and apps. It fills the screen without a desktop
 and starts at boot, as the services rosebud and rosebush.
END
dpkg-deb --root-owner-group --build "$root" dist/rosebush.deb
