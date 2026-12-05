#!/bin/sh
# Downloads sandbox images as tarballs with crane so the sandbox Docker daemon
# itself never needs network egress (it lives on an internal-only network).
set -eu

platform="${ANVIL_SANDBOX_PLATFORM:-linux/amd64}"
crane_bin="$(command -v crane || echo /ko-app/crane)"

fetch() {
  name="$1"
  ref="$2"
  out="/images/${name}.tar"
  if [ -s "$out" ] && [ "$(cat "${out}.ref" 2>/dev/null || true)" = "${ref}@${platform}" ]; then
    echo "cached ${ref} (${platform})"
    return
  fi
  "$crane_bin" pull --platform "$platform" "$ref" "${out}.tmp"
  mv "${out}.tmp" "$out"
  echo "${ref}@${platform}" > "${out}.ref"
  echo "fetched ${ref} (${platform})"
}

fetch python "${ANVIL_SANDBOX_PYTHON_IMAGE:-python:3.13-alpine}"
fetch node "${ANVIL_SANDBOX_NODE_IMAGE:-node:22-alpine}"
