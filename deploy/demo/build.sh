#!/usr/bin/env bash
# Build one release of the public demo.
# Usage: KLINX_SERVER=<release server with the debugger feature> build.sh RELEASE OUT EARLIER_PAGES
# OUT/pages is what Pages serves, OUT/host what the demo host needs.
# EARLIER_PAGES is the pages folder of the release before. Its files are kept,
# because tabs that are open during the update still load them.
set -euo pipefail
: "${KLINX_SERVER:?Build the server first}"
release=$1
[[ $release =~ ^[a-z0-9][a-z0-9-]{0,40}$ ]] || { echo "Use a-z, 0-9 and - in the name of a release" >&2; exit 1; }
out=$(realpath -m "$2")
earlier=$(realpath -e "$3")
server=$(realpath -e "$KLINX_SERVER")
cd "$(dirname "$0")/../.."
if [ -e "$out" ]; then echo "$out exists already" >&2; exit 1; fi
mkdir -p "$out/pages" "$out/host/dist"
cp -r "$earlier/." "$out/pages/"
mkdir -p "$out/pages/assets" "$out/pages/demo"
cp web/dist/assets/* "$out/pages/assets/"
# The start page is not part of the web build, so it needs names that stay.
install -m 0644 web/dist/assets/geist-latin-wght-normal-*.woff2 "$out/pages/assets/geist.woff2"
install -m 0644 web/dist/assets/geist-mono-latin-wght-normal-*.woff2 "$out/pages/assets/geist-mono.woff2"
node deploy/demo/start.mjs > "$out/pages/index.html"
sed 's/<html /<html data-workspace="true" data-auth="demo" /' web/dist/index.html > "$out/pages/demo/index.html"
grep -q 'data-auth="demo"' "$out/pages/demo/index.html"
install -m 0644 deploy/demo/worker.js "$out/pages/_worker.js"

echo "$release" > "$out/host/release"
install -m 0755 "$server" "$out/host/klinx-server"
cp -r web/dist/. "$out/host/dist/"
install -m 0644 deploy/demo/klinx-demo@.service deploy/demo/klinx-demo.slice "$out/host/"
install -m 0755 deploy/demo/release.sh "$out/host/"
tar -C "$out/host" -czf "$out/host.tar.gz" .
