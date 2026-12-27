#!/bin/sh
# Prints the version of this build: that of Cargo.toml for a release, and an earlier one with date and commit for all others.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
case "${GITHUB_REF:-}" in
    refs/tags/v"$version") echo "$version" ;;
    refs/tags/*) echo "The tag is not v$version, the version in Cargo.toml." >&2; exit 1 ;;
    *) echo "$version~git$(TZ=UTC git log -1 --date=format-local:%Y%m%d%H%M%S --format=%cd.%h)" ;;
esac
