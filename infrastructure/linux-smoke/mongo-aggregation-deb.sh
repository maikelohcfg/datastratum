#!/bin/bash
set -euo pipefail
[[ $(id -u) != 0 && $(dpkg-deb --field /proof/app.deb Architecture) == amd64 ]]
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export DATASTRATUM_STATE_DIR="$work/state" XDG_RUNTIME_DIR="$work/runtime"
export XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"
export DS_MONGO_HOST=127.0.0.1 DS_MONGO_PORT=27017 DS_MONGO_DATABASE=ds_collection_proof
export DS_MONGO_USERNAME=ds_find_only DS_MONGO_AUTH_DATABASE=ds_collection_proof DS_MONGO_CA_FILE=/proof/ca.crt
export DS_MONGO_PASSWORD_FILE="$work/reader"
cat > "$DS_MONGO_PASSWORD_FILE"
proof_args=()
if [[ ${1:-environment} == saved ]]; then
    cp /proof/ca.crt "$work/selected-fixture.pem"
    cp /proof/unrelated.crt "$work/unrelated.pem"
    proof_args+=("$work/selected-fixture.pem" "$work/unrelated.pem")
fi
dpkg-deb --extract /proof/app.deb "$work/extracted"
dpkg-query -W libwebkit2gtk-4.1-0
xvfb-run -a --server-args="-screen 0 1440x900x24" dbus-run-session -- /usr/bin/python3 \
    /proof/mongo-aggregation-ui.py "$work/extracted/usr/bin/datastratum-desktop" "${proof_args[@]}"
for journal_file in "$DATASTRATUM_STATE_DIR"/activity.sqlite*; do
    if [[ -f "$journal_file" ]]; then cp "$journal_file" /capture/; fi
done
sha256sum /proof/app.deb
