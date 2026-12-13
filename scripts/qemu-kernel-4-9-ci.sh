#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/qemu-kernel-4-9.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
artifacts="$work/musl-artifacts.jsonl"

cargo test --locked --target x86_64-unknown-linux-musl --no-run \
    --lib --test integration_test --message-format=json-render-diagnostics > "$artifacts"

artifact_path() {
    jq -ers --arg name "$1" '
        [.[] | select(
            .reason == "compiler-artifact" and .profile.test
            and .target.name == $name and .executable != null
        ) | .executable]
        | if length == 1 then .[0]
          else error("expected one test executable for " + $name)
          end
    ' "$artifacts"
}

unit_bin=$(artifact_path swmr_barrier)
integration_bin=$(artifact_path integration_test)
test -x "$unit_bin"
test -x "$integration_bin"

bash "$root/scripts/qemu-test.sh" "$unit_bin"
bash "$root/scripts/qemu-test.sh" "$integration_bin"
