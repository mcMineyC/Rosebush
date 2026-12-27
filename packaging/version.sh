#!/bin/sh
# Prints the version of this build: that of the tag for a release. All others get one before that of Cargo.toml, with date and commit.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
case "${GITHUB_REF:-}" in
    refs/tags/v[0-9]*) echo "${GITHUB_REF#refs/tags/v}" ;;
    *) echo "$version~git$(TZ=UTC git log -1 --date=format-local:%Y%m%d%H%M%S --format=%cd.%h)" ;;
esac
