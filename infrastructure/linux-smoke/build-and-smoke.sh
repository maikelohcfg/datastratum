#!/usr/bin/env bash
set -euo pipefail

# Each snapshot builds at /work against the same Cargo target volume. Stage
# sources only after the previous snapshot has finished publishing its package.
# Otherwise Cargo can see the newer snapshot's files as older than artifacts
# which were just built by the preceding snapshot.
mkdir -p /work/target
exec 9>/work/target/.datastratum-package.lock
flock -x 9
# The tar uses deterministic timestamps for evidence. Refresh the extracted
# source mtimes so Cargo rechecks local crates against the persistent target.
tar -mxf /input/source.tar -C /work
cd /work
sha256sum /input/source.tar Cargo.lock pnpm-lock.yaml
node -p 'process.platform + " " + process.arch + " " + process.version'
rustc -Vv
dpkg-query -W libwebkit2gtk-4.1-0
pnpm install --frozen-lockfile --store-dir /cache/pnpm
pnpm --filter @datastratum/desktop exec vite --version
pnpm tauri build --ci --bundles deb,rpm -- --locked

packages=(target/release/bundle/deb/*.deb)
[[ ${#packages[@]} == 1 && -s "${packages[0]}" ]]
mkdir -p /output /tmp/unpacked
install -m 0644 "${packages[0]}" /output/
dpkg-deb --info "${packages[0]}"
dpkg-deb --extract "${packages[0]}" /tmp/unpacked
install -d -m 0700 -o smoketest -g smoketest /tmp/datastratum-xdg
runuser -u smoketest -- env HOME=/home/smoketest XDG_RUNTIME_DIR=/tmp/datastratum-xdg \
    xvfb-run -a dbus-run-session -- node apps/desktop/scripts/native-smoke.mjs \
    /tmp/unpacked/usr/bin/datastratum-desktop
sha256sum "${packages[0]}"


rpms=(target/release/bundle/rpm/*.rpm)
[[ ${#rpms[@]} == 1 && -s "${rpms[0]}" ]]
install -m 0644 "${rpms[0]}" /output/
sha256sum "${rpms[0]}"
