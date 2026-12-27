#!/bin/sh
# Builds dist/rosebush.apk for Android 9 or newer.
# Usage: scripts/android.sh [Rust target...], by default for phones. 32-bit ones do not work: there is no ready-made Skia for them.
# Needs Android Studio with an NDK, and the targets from `rustup target add`.
set -eu
cd "$(dirname "$0")/.."
[ $# -gt 0 ] || set -- aarch64-linux-android
newest() { ls -d "$1"/[0-9]* | grep -v -- -rc | sort -V | tail -1; }

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export ANDROID_NDK_ROOT="${ANDROID_NDK_ROOT:-$(newest "$ANDROID_HOME/ndk")}"
export JAVA_HOME="${JAVA_HOME:-/Applications/Android Studio.app/Contents/jbr/Contents/Home}"
export PATH="$JAVA_HOME/bin:$PATH"
tools=$(newest "$ANDROID_HOME/build-tools")
platform="$ANDROID_HOME/platforms/android-35/android.jar"
clang=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
api=28
work=target/apk
rm -rf "$work"
mkdir -p "$work/classes" dist

# The wake word needs TensorFlow Lite, which its Rust library brings along for computers only.
runtime=target/tensorflow-lite-2.16.1.aar
[ -f "$runtime" ] || curl -sfL -o "$runtime" https://repo1.maven.org/maven2/org/tensorflow/tensorflow-lite/2.16.1/tensorflow-lite-2.16.1.aar
echo "34b065817e294e7dd3569504e8b9454938ceae453b6a459da54d5f6e45d3c94e  $runtime" | shasum -a 256 -c -

for target in "$@"; do
    case $target in
        aarch64-linux-android) abi=arm64-v8a ;;
        x86_64-linux-android) abi=x86_64 ;;
        *) echo "Unknown target: $target"; exit 1 ;;
    esac
    name=$(echo "$target" | tr - _)
    export "CC_$name=$clang/$target$api-clang" "CXX_$name=$clang/$target$api-clang++" "AR_$name=$clang/llvm-ar"
    export "CARGO_TARGET_$(echo "$name" | tr a-z A-Z)_LINKER=$clang/$target$api-clang"
    cargo build --release -p rosebush-android --target "$target"
    mkdir -p "$work/lib/$abi"
    cp "target/$target/release/librosebush_android.so" "$work/lib/$abi/"
    unzip -q -o -j "$runtime" "jni/$abi/libtensorflowlite_jni.so" -d "$work/lib/$abi"
    # The C++ library, where something links to it.
    if "$clang/llvm-readelf" -d "$work/lib/$abi/librosebush_android.so" | grep -q libc++_shared; then
        cp "$clang/../sysroot/usr/lib/$target/libc++_shared.so" "$work/lib/$abi/"
    fi
done

javac --release 11 -Xlint:-options -cp "$platform" -d "$work/classes" android/java/dev/rosebush/app/*.java
"$tools/d8" --release --min-api $api --lib "$platform" --output "$work" "$work"/classes/dev/rosebush/app/*.class
"$tools/aapt2" compile --dir android/res -o "$work/res.zip"
"$tools/aapt2" link -I "$platform" --manifest android/AndroidManifest.xml --replace-version --version-name "$(packaging/version.sh)" -o "$work/unsigned.apk" "$work/res.zip"
# Uncompressed libraries load straight from the package.
(cd "$work" && zip -q unsigned.apk classes.dex && zip -q -0 -r unsigned.apk lib)
"$tools/zipalign" -f -P 16 4 "$work/unsigned.apk" "$work/aligned.apk"

# Android only updates an app that has the same signature, so keep this key.
key="${ROSEBUSH_KEYSTORE:-$HOME/.android/debug.keystore}"
[ -f "$key" ] || keytool -genkeypair -keystore "$key" -storepass android -keypass android -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug"
export ROSEBUSH_KEYSTORE_PASSWORD="${ROSEBUSH_KEYSTORE_PASSWORD:-android}"
"$tools/apksigner" sign --ks "$key" --ks-pass env:ROSEBUSH_KEYSTORE_PASSWORD --out dist/rosebush.apk "$work/aligned.apk"
"$tools/apksigner" verify dist/rosebush.apk
ls -lh dist/rosebush.apk
