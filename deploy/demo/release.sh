#!/usr/bin/env bash
# Runs on the demo host, as root, in the unpacked `host` folder of a release.
# Starts the release next to the running one, on the same port, then stops the
# one before. That one finishes its running tests first. People keep working:
# drafts are in the browser, and the client repeats a request that was cut off and
# a test whose result is gone.
set -euo pipefail
cd "$(dirname "$0")"
release=$(cat release)
[[ $release =~ ^[a-z0-9][a-z0-9-]{0,40}$ ]] || { echo "Unexpected name of a release" >&2; exit 1; }
unit=klinx-demo@$release.service
home=/opt/klinx-demo/releases/$release
if [ -e "$home" ]; then echo "$release was installed before. Give each release its own name." >&2; exit 1; fi
before=$(systemctl list-units --all --no-legend --plain 'klinx-demo@*' | awk '{print $1}')
# Only a complete copy gets the name.
rm -rf "$home.part"
install -d -m 0755 "$home.part"
cp -r klinx-server dist "$home.part/"
chmod -R u=rwX,go=rX "$home.part"
mv "$home.part" "$home"
install -m 0644 klinx-demo@.service klinx-demo.slice /etc/systemd/system/
systemctl daemon-reload
undo() { systemctl disable --now --quiet "$unit" || true; echo "$release did not start. A release that ran before still runs." >&2; exit 1; }
systemctl enable --quiet "$unit" && systemctl start "$unit" || undo
listens() { ss -ltnpH 'sport = :18700' | grep -q "pid=$(systemctl show -P MainPID "$unit"),"; }
for _ in $(seq 1 40); do listens && break; sleep 0.25; done
listens || undo
for old in $before; do [ "$old" = "$unit" ] || systemctl disable --now --quiet "$old"; done
echo "$release serves the demo now"
