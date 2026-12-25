#!/usr/bin/env bash
# Two-user check of the Linux peer-owner lookup in a disposable container.
# Usage: crates/assistant-endpoint/tests/linux/two_users.sh [IMAGE]
# Builds a standalone copy of the crate as user alice (uid 1001), runs its tests, starts the
# fixture endpoint as alice and probes it as alice, bob (uid 1002) and root.
set -euo pipefail
IMAGE="${1:-rust:1.96.1-bookworm}"
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir "$WORK/ae"
cp -R "$ROOT/crates/assistant-endpoint/"{src,examples,tests,build.rs} "$WORK/ae/"
cp "$ROOT/Cargo.lock" "$WORK/ae/"
python3 -I - "$ROOT/crates/assistant-endpoint/Cargo.toml" "$WORK/ae/Cargo.toml" "$ROOT/Cargo.toml" <<'PY'
import re, sys, tomllib
s = open(sys.argv[1]).read()
# The copied Cargo.lock records the crate at the workspace version.
version = tomllib.load(open(sys.argv[3], "rb"))["workspace"]["package"]["version"]
for k, v in [("rust-version", '"1.96.1"'), ("version", f'"{version}"'), ("edition", '"2024"'), ("license", '"Apache-2.0"')]:
    s = re.sub(rf"^{k}\.workspace = true$", f"{k} = {v}", s, flags=re.M)
s = re.sub(r"^(authors|repository|publish)\.workspace = true\n", "", s, flags=re.M)
s = s.replace("serde.workspace = true", 'serde = { version = "1", features = ["derive"] }')
s = s.replace('serde_json = { workspace = true, features = ["raw_value"] }', 'serde_json = { version = "1", features = ["raw_value"] }')
open(sys.argv[2], "w").write(s + "\n[workspace]\n")
PY
cat > "$WORK/run.sh" <<'IN'
set -eu
useradd -m -u 1001 alice; useradd -m -u 1002 bob
cp -r /src /home/alice/ae && chown -R alice:alice /home/alice/ae
echo "== build and test as alice (uid 1001), $(uname -sm)"
runuser -u alice -- sh -c 'cd ~/ae && export CARGO_HOME=~/cargo CARGO_TARGET_DIR=~/target CARGO_PROFILE_DEV_DEBUG=0 && cargo test --features peer-fixture 2>&1 | grep -E "test result|FAILED|panicked|^test " ; cargo build --example fixture_endpoint 2>&1 | tail -1'
runuser -u alice -- sh -c 'sleep 120 | ~/target/debug/examples/fixture_endpoint --port 47123 --store ~/store.json > ~/out 2>&1' &
sleep 3
cat /home/alice/out | head -1
probe() { code=$(runuser -u "$1" -- curl -s -o /dev/null -w "%{http_code}" "$2"; echo " exit=$?"); echo "$1 -> $2 : $code"; }
U=http://127.0.0.1:47123/.well-known/oauth-authorization-server
probe alice $U
probe bob $U
probe root $U
probe alice "http://[::1]:47123/.well-known/oauth-authorization-server"
probe alice $U
echo "== bob holds an open connection while alice still gets through"
runuser -u bob -- bash -c "exec 3<>/dev/tcp/127.0.0.1/47123 2>/dev/null; printf 'GET / HTTP/1.1\r\nHost: 127.0.0.1:47123\r\n\r\n' >&3; timeout 3 cat <&3 | head -c 20; echo bob-read-done" || true
probe alice $U
IN
docker run --rm --name ds-assistant-two-users -v "$WORK/ae:/src:ro" -v "$WORK/run.sh:/run.sh:ro" "$IMAGE" bash /run.sh
