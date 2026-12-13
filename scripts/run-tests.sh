#!/usr/bin/env bash
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"

PROFILE="debug"
DO_BUILD=1
FAILURES_ONLY=0
SHOW_HELP=0

for arg in "$@"; do
    case "$arg" in
        --release)          PROFILE="release" ;;
        --no-build)         DO_BUILD=0 ;;
        --failures-only|-q) FAILURES_ONLY=1 ;;
        -h|--help)          SHOW_HELP=1 ;;
    esac
done

BIN_DIR="$TARGET_DIR/$PROFILE"

find_runner() {
    if [[ -x "$BIN_DIR/run-integration-tests.exe" ]]; then
        printf '%s' "$BIN_DIR/run-integration-tests.exe"
    elif [[ -x "$BIN_DIR/run-integration-tests" ]]; then
        printf '%s' "$BIN_DIR/run-integration-tests"
    fi
}

build_runner_only() {
    local build_args=(build --quiet -p run-integration-tests --bin run-integration-tests)
    if [[ "$PROFILE" == "release" ]]; then
        build_args+=(--release)
    fi
    (cd "$ROOT_DIR" && cargo "${build_args[@]}")
}

RUNNER_BIN="$(find_runner)"

if [[ "$SHOW_HELP" -eq 1 ]]; then
    if [[ -z "$RUNNER_BIN" ]]; then
        build_runner_only || exit $?
        RUNNER_BIN="$(find_runner)"
    fi
    HUPALUDB_RUNNER_PREBUILT=1 exec "$RUNNER_BIN" "$@"
fi

if [[ "$DO_BUILD" -eq 1 ]]; then
    build_args=(build -p hupaludb -p run-integration-tests --bin hupaludb --bin run-integration-tests)
    if [[ "$PROFILE" == "release" ]]; then
        build_args+=(--release)
    fi
    if [[ "$FAILURES_ONLY" -eq 1 ]]; then
        build_args+=(--quiet)
    else
        printf 'Building hupaludb (%s)...\n' "$PROFILE"
    fi
    (cd "$ROOT_DIR" && cargo "${build_args[@]}") || exit $?
    RUNNER_BIN="$(find_runner)"
elif [[ -z "$RUNNER_BIN" ]]; then
    build_runner_only || exit $?
    RUNNER_BIN="$(find_runner)"
fi

if [[ -z "$RUNNER_BIN" ]]; then
    echo "Error: run-integration-tests binary not found in $BIN_DIR" >&2
    exit 1
fi

HUPALUDB_RUNNER_PREBUILT=1 exec "$RUNNER_BIN" "$@"
