#!/bin/sh
# Makes dist/Rosebush.AppImage for x86_64 from target/release.
# Build before: cargo build --release -p rosebud -p rosebush
set -eu
cd "$(dirname "$0")/.."
root=target/Rosebush.AppDir
tools=target/appimage
rm -rf "$root"
mkdir -p "$root/usr/bin" "$root/usr/libexec" "$tools" dist
fetch() {
    [ -f "$tools/$1" ] || curl -sfL -o "$tools/$1" "$2"
    echo "$3  $tools/$1" | sha256sum -c -
}
fetch appimagetool https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
fetch runtime https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
chmod +x "$tools/appimagetool"

# src/main.rs looks for the service in libexec. The libraries that both need are part of every desktop.
install -m 755 target/release/rosebud "$root/usr/bin/"
install -m 755 target/release/rosebush "$root/usr/libexec/"
ln -s usr/bin/rosebud "$root/AppRun"
cp assets/app/rosebush.png "$root/rosebush.png"
cat > "$root/rosebush.desktop" <<END
[Desktop Entry]
Type=Application
Name=Rosebush
Comment=Smart display for Home Assistant
Exec=rosebud
Icon=rosebush
Categories=Utility;
END
# Without FUSE, which the machines of GitHub do not have.
ARCH=x86_64 "$tools/appimagetool" --appimage-extract-and-run --no-appstream --runtime-file "$tools/runtime" "$root" dist/Rosebush.AppImage
