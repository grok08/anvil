#!/bin/sh
# Loads pre-fetched sandbox image tarballs into the isolated sandbox daemon and
# tags them with the exact references the server runs with `--pull never`.
set -eu

load() {
  name="$1"
  ref="$2"
  tar="/images/${name}.tar"
  if docker image inspect "$ref" >/dev/null 2>&1; then
    echo "present ${ref}"
    return
  fi
  loaded="$(docker load -i "$tar" | sed -nE 's/^Loaded image( ID)?: //p' | head -n 1)"
  if [ -z "$loaded" ]; then
    echo "failed to load ${tar}" >&2
    exit 1
  fi
  if [ "$loaded" != "$ref" ]; then
    docker tag "$loaded" "$ref"
  fi
  echo "loaded ${ref}"
}

load python "${ANVIL_SANDBOX_PYTHON_IMAGE:-python:3.13-alpine}"
load node "${ANVIL_SANDBOX_NODE_IMAGE:-node:22-alpine}"
docker image ls
