#!/usr/bin/env bash
set -uo pipefail

# ==============================================================================
# rust-db Integration Test Runner
#
# Directory structure:
#   integration_tests/
#     <dataset>/
#       db.qm       (must contain at least 20 nodes and 20 edges)
#       pre/        (optional; setup queries executed in alphabetical order after bulk_import)
#       queries/    (supports nested subfolders; *.ordered.* enforces row order)
#       results/    (mirrors queries/ with CSV files)
#       errors/     (optional; supports nested subfolders; any clean error passes)
# ==============================================================================

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
TESTS_DIR="${INTEGRATION_TESTS_DIR:-$ROOT_DIR/integration_tests}"

MIN_NODES=20
MIN_EDGES=20

PROFILE="debug"
DO_BUILD=1
USE_COLOR=1
KEEP_DBS=0
FAILURES_ONLY=0
FILTER=""

if [[ -n "${NO_COLOR:-}" ]]; then
    USE_COLOR=0
fi

usage() {
    cat <<EOF
Usage: ./scripts/run-tests [OPTIONS] [FILTER]

Run all integration tests under integration_tests/.

Options:
  --release         Build and run using release binaries
  --no-build        Skip running 'cargo build' before tests
  --keep-dbs        Keep imported graph folders in target/integration_dbs/
  --no-color        Disable colored terminal output
  --failures-only   Suppress PASS lines and build status; show only failures and summary
  -h, --help        Show this help message

Arguments:
  FILTER        Optional substring filter matching dataset name or test path
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --release)
            PROFILE="release"
            shift
            ;;
        --no-build)
            DO_BUILD=0
            shift
            ;;
        --keep-dbs)
            KEEP_DBS=1
            shift
            ;;
        --no-color)
            USE_COLOR=0
            shift
            ;;
        --failures-only|-q)
            FAILURES_ONLY=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            echo "Error: Unknown option '$1'" >&2
            usage >&2
            exit 1
            ;;
        *)
            if [[ -n "$FILTER" ]]; then
                echo "Error: Multiple filters provided ('$FILTER' and '$1')" >&2
                exit 1
            fi
            FILTER="$1"
            shift
            ;;
    esac
done

# Terminal colors
if [[ "$USE_COLOR" -eq 1 ]]; then
    GREEN=$'\033[0;32m'
    BOLD_GREEN=$'\033[1;32m'
    RED=$'\033[0;31m'
    BOLD_RED=$'\033[1;31m'
    YELLOW=$'\033[0;33m'
    CYAN=$'\033[0;36m'
    BOLD=$'\033[1m'
    DIM=$'\033[2m'
    RESET=$'\033[0m'
else
    GREEN=""
    BOLD_GREEN=""
    RED=""
    BOLD_RED=""
    YELLOW=""
    CYAN=""
    BOLD=""
    DIM=""
    RESET=""
fi

to_native_path() {
    if command -v cygpath >/dev/null 2>&1; then
        cygpath -w "$1"
    else
        printf '%s' "$1"
    fi
}

strip_query_ext() {
    local p="$1"
    case "$p" in
        *.mql)   printf '%s' "${p%.mql}" ;;
        *.query) printf '%s' "${p%.query}" ;;
        *.rq)    printf '%s' "${p%.rq}" ;;
        *.sql)   printf '%s' "${p%.sql}" ;;
        *.txt)   printf '%s' "${p%.txt}" ;;
        *)       printf '%s' "$p" ;;
    esac
}

normalize_csv() {
    local in_file="$1"
    local out_file="$2"
    tr -d '\r' < "$in_file" | awk '
        { lines[NR] = $0 }
        END {
            n = NR
            while (n > 0 && lines[n] == "") n--
            for (i = 1; i <= n; i++) print lines[i]
        }
    ' > "$out_file"
}

print_diff_snippet() {
    local expected_file="$1"
    local actual_file="$2"
    local label_expected="$3"
    local label_actual="$4"
    local max_lines=30
    local line_count=0

    while IFS= read -r line; do
        line_count=$((line_count + 1))
        if [[ "$line_count" -gt "$max_lines" ]]; then
            printf '      %s... (diff truncated)%s\n' "$DIM" "$RESET"
            break
        fi
        case "$line" in
            ---*|+++*|@@*)
                printf '      %s%s%s\n' "$DIM" "$line" "$RESET"
                ;;
            -*)
                printf '      %s%s%s\n' "$RED" "$line" "$RESET"
                ;;
            +*)
                printf '      %s%s%s\n' "$GREEN" "$line" "$RESET"
                ;;
            *)
                printf '      %s\n' "$line"
                ;;
        esac
    done < <(diff -u --label "$label_expected" --label "$label_actual" "$expected_file" "$actual_file" || true)
}

# Build binaries
if [[ "$DO_BUILD" -eq 1 ]]; then
    build_args=(build --bin bulk_import --bin query)
    if [[ "$PROFILE" == "release" ]]; then
        build_args+=(--release)
    fi
    if [[ "$FAILURES_ONLY" -eq 1 ]]; then
        build_args+=(--quiet)
    else
        printf '%sBuilding binaries (%s)...%s\n' "$DIM" "$PROFILE" "$RESET"
    fi
    (cd "$ROOT_DIR" && cargo "${build_args[@]}") || exit 1
fi

BIN_DIR="$ROOT_DIR/target/$PROFILE"
if [[ -x "$BIN_DIR/bulk_import.exe" ]]; then
    BULK_IMPORT_BIN="$BIN_DIR/bulk_import.exe"
elif [[ -x "$BIN_DIR/bulk_import" ]]; then
    BULK_IMPORT_BIN="$BIN_DIR/bulk_import"
else
    printf '%sError: bulk_import binary not found in %s%s\n' "$BOLD_RED" "$BIN_DIR" "$RESET" >&2
    exit 1
fi

if [[ -x "$BIN_DIR/query.exe" ]]; then
    QUERY_BIN="$BIN_DIR/query.exe"
elif [[ -x "$BIN_DIR/query" ]]; then
    QUERY_BIN="$BIN_DIR/query"
else
    printf '%sError: query binary not found in %s%s\n' "$BOLD_RED" "$BIN_DIR" "$RESET" >&2
    exit 1
fi

if [[ ! -d "$TESTS_DIR" ]]; then
    printf '%sError: Directory '\''%s'\'' not found.%s\n' "$BOLD_RED" "$TESTS_DIR" "$RESET" >&2
    exit 1
fi

# Temporary workspace cleaned up automatically on exit
TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

if [[ "$KEEP_DBS" -eq 1 ]]; then
    DB_OUT_DIR="$ROOT_DIR/target/integration_dbs"
    mkdir -p "$DB_OUT_DIR"
else
    DB_OUT_DIR="$TMP_DIR"
fi

# Discover dataset directories (sorted)
DATASETS=()
while IFS= read -r dir; do
    [[ -n "$dir" ]] && DATASETS+=("$dir")
done < <(find "$TESTS_DIR" -mindepth 1 -maxdepth 1 -type d | LC_ALL=C sort)

if [[ "${#DATASETS[@]}" -eq 0 ]]; then
    printf '%sNo dataset folders found under %s%s\n' "$YELLOW" "$TESTS_DIR" "$RESET"
    exit 1
fi

# Summary tracking arrays
DS_NAMES=()
DS_TOTAL=()
DS_PASSED=()
DS_FAILED=()

GRAND_TOTAL=0
GRAND_PASSED=0
GRAND_FAILED=0

if [[ "$FAILURES_ONLY" -eq 0 ]]; then
    printf '\n%s=== rust-db Integration Test Suite ===%s\n' "$BOLD" "$RESET"
fi

for ds_dir in "${DATASETS[@]}"; do
    ds_name="$(basename "$ds_dir")"
    db_qm="$ds_dir/db.qm"
    pre_dir="$ds_dir/pre"
    queries_dir="$ds_dir/queries"
    results_dir="$ds_dir/results"
    errors_dir="$ds_dir/errors"

    # Determine if filter matches dataset name directly
    ds_filter_match=0
    if [[ -z "$FILTER" || "$ds_name" == *"$FILTER"* ]]; then
        ds_filter_match=1
    fi

    # Collect query files
    query_files=()
    if [[ -d "$queries_dir" ]]; then
        while IFS= read -r f; do
            [[ -z "$f" ]] && continue
            rel="${f#"$queries_dir/"}"
            if [[ "$ds_filter_match" -eq 1 || "$ds_name/$rel" == *"$FILTER"* ]]; then
                query_files+=("$rel")
            fi
        done < <(find "$queries_dir" -type f | LC_ALL=C sort)
    fi

    # Collect error files (optional)
    error_files=()
    if [[ -d "$errors_dir" ]]; then
        while IFS= read -r f; do
            [[ -z "$f" ]] && continue
            rel="${f#"$errors_dir/"}"
            if [[ "$ds_filter_match" -eq 1 || "$ds_name/errors/$rel" == *"$FILTER"* ]]; then
                error_files+=("$rel")
            fi
        done < <(find "$errors_dir" -type f | LC_ALL=C sort)
    fi

    # Skip dataset if filter excludes all its tests
    if [[ -n "$FILTER" && "$ds_filter_match" -eq 0 && "${#query_files[@]}" -eq 0 && "${#error_files[@]}" -eq 0 ]]; then
        continue
    fi

    ds_header_printed=0
    ensure_ds_header() {
        if [[ "$ds_header_printed" -eq 0 ]]; then
            printf '\n%s[%s]%s %s(%s/db.qm)%s\n' "$CYAN$BOLD" "$ds_name" "$RESET" "$DIM" "$ds_name" "$RESET"
            ds_header_printed=1
        fi
    }

    if [[ "$FAILURES_ONLY" -eq 0 ]]; then
        ensure_ds_header
    fi

    ds_total=0
    ds_passed=0
    ds_failed=0

    if [[ ! -f "$db_qm" ]]; then
        ensure_ds_header
        printf '  %sFAIL%s  Missing graph file: %s/db.qm\n' "$BOLD_RED" "$RESET" "$ds_name"
        ds_total=1
        ds_failed=1
        DS_NAMES+=("$ds_name")
        DS_TOTAL+=("$ds_total")
        DS_PASSED+=("$ds_passed")
        DS_FAILED+=("$ds_failed")
        GRAND_TOTAL=$((GRAND_TOTAL + ds_total))
        GRAND_FAILED=$((GRAND_FAILED + ds_failed))
        continue
    fi

    # Bulk import db.qm into a graph folder (containing graph.db and sibling files)
    db_dir="$DB_OUT_DIR/${ds_name}"
    rm -rf "$db_dir"
    import_log="$TMP_DIR/${ds_name}.import.log"
    if ! "$BULK_IMPORT_BIN" "$(to_native_path "$db_qm")" "$(to_native_path "$db_dir")" >"$import_log" 2>&1; then
        ensure_ds_header
        printf '  %sFAIL%s  Bulk import failed for %s/db.qm\n' "$BOLD_RED" "$RESET" "$ds_name"
        while IFS= read -r line; do
            printf '        %s%s%s\n' "$RED" "$line" "$RESET"
        done < "$import_log"
        ds_total=1
        ds_failed=1
        DS_NAMES+=("$ds_name")
        DS_TOTAL+=("$ds_total")
        DS_PASSED+=("$ds_passed")
        DS_FAILED+=("$ds_failed")
        GRAND_TOTAL=$((GRAND_TOTAL + ds_total))
        GRAND_FAILED=$((GRAND_FAILED + ds_failed))
        continue
    fi

    # Enforce minimum dataset size (at least MIN_NODES nodes and MIN_EDGES edges)
    node_count="$(tr -d '\r' < "$import_log" | awk '/^[[:space:]]*Nodes imported:[[:space:]]*[0-9]+[[:space:]]*$/ { print $NF; exit }')"
    edge_count="$(tr -d '\r' < "$import_log" | awk '/^[[:space:]]*Edges imported:[[:space:]]*[0-9]+[[:space:]]*$/ { print $NF; exit }')"
    if [[ -z "$node_count" || -z "$edge_count" ]]; then
        ds_total=$((ds_total + 1))
        ds_failed=$((ds_failed + 1))
        ensure_ds_header
        printf '  %sFAIL%s  db.qm %s[min-size]%s\n' "$BOLD_RED" "$RESET" "$DIM" "$RESET"
        printf '        %sCould not determine imported node/edge counts from bulk_import output%s\n' "$RED" "$RESET"
    elif [[ "$node_count" -lt "$MIN_NODES" || "$edge_count" -lt "$MIN_EDGES" ]]; then
        ds_total=$((ds_total + 1))
        ds_failed=$((ds_failed + 1))
        ensure_ds_header
        printf '  %sFAIL%s  db.qm %s[min-size]%s\n' "$BOLD_RED" "$RESET" "$DIM" "$RESET"
        printf '        %sDataset has %d nodes and %d edges (minimum required: %d nodes and %d edges)%s\n' \
            "$RED" "$node_count" "$edge_count" "$MIN_NODES" "$MIN_EDGES" "$RESET"
    fi

    native_db="$(to_native_path "$db_dir")"

    # Execute optional pre/ setup queries in alphabetical order before test queries
    pre_failed=0
    if [[ -d "$pre_dir" ]]; then
        pre_files=()
        while IFS= read -r f; do
            [[ -z "$f" ]] && continue
            pre_files+=("${f#"$pre_dir/"}")
        done < <(find "$pre_dir" -type f | LC_ALL=C sort)

        for rel in "${pre_files[@]}"; do
            pre_path="$pre_dir/$rel"
            pre_out="$TMP_DIR/pre_actual.out"
            pre_err="$TMP_DIR/pre_actual.stderr"
            "$QUERY_BIN" --csv --file "$(to_native_path "$pre_path")" "$native_db" >"$pre_out" 2>"$pre_err"
            rc=$?
            if [[ "$rc" -ne 0 ]]; then
                pre_failed=1
                ds_total=$((ds_total + 1))
                ds_failed=$((ds_failed + 1))
                ensure_ds_header
                printf '  %sFAIL%s  pre/%s %s[pre]%s\n' "$BOLD_RED" "$RESET" "$rel" "$DIM" "$RESET"
                printf '        %sPre-query exited with code %d:%s\n' "$RED" "$rc" "$RESET"
                while IFS= read -r line; do
                    printf '        %s%s%s\n' "$DIM" "$line" "$RESET"
                done < "$pre_err"
                break
            elif [[ "$FAILURES_ONLY" -eq 0 ]]; then
                printf '  %sPRE %s  pre/%s\n' "$CYAN" "$RESET" "$rel"
            fi
        done
    fi

    if [[ "$pre_failed" -eq 1 ]]; then
        DS_NAMES+=("$ds_name")
        DS_TOTAL+=("$ds_total")
        DS_PASSED+=("$ds_passed")
        DS_FAILED+=("$ds_failed")
        GRAND_TOTAL=$((GRAND_TOTAL + ds_total))
        GRAND_FAILED=$((GRAND_FAILED + ds_failed))
        continue
    fi

    matched_results_file="$TMP_DIR/${ds_name}.matched_results.txt"
    : > "$matched_results_file"

    # Run positive query tests
    for rel in "${query_files[@]}"; do
        ds_total=$((ds_total + 1))
        query_path="$queries_dir/$rel"
        stem="$(strip_query_ext "$rel")"

        is_ordered=0
        tag=""
        if [[ "$stem" == *.ordered ]]; then
            is_ordered=1
            tag=" ${DIM}[ordered]${RESET}"
        fi

        # Resolve expected result file in results/
        expected_path=""
        matched_rel=""
        if [[ -f "$results_dir/${stem}.csv" ]]; then
            expected_path="$results_dir/${stem}.csv"
            matched_rel="${stem}.csv"
        elif [[ -f "$results_dir/$rel" ]]; then
            expected_path="$results_dir/$rel"
            matched_rel="$rel"
        elif [[ -f "$results_dir/$stem" ]]; then
            expected_path="$results_dir/$stem"
            matched_rel="$stem"
        fi

        if [[ -z "$expected_path" ]]; then
            ds_failed=$((ds_failed + 1))
            ensure_ds_header
            printf '  %sFAIL%s  %s%s\n' "$BOLD_RED" "$RESET" "$rel" "$tag"
            printf '        %sMissing expected result file (expected results/%s.csv)%s\n' "$RED" "$stem" "$RESET"
            continue
        fi

        printf '%s\n' "$matched_rel" >> "$matched_results_file"

        actual_raw="$TMP_DIR/actual_raw.csv"
        stderr_file="$TMP_DIR/query.stderr"
        "$QUERY_BIN" --csv --file "$(to_native_path "$query_path")" "$native_db" >"$actual_raw" 2>"$stderr_file"
        rc=$?

        if [[ "$rc" -ne 0 ]]; then
            ds_failed=$((ds_failed + 1))
            ensure_ds_header
            printf '  %sFAIL%s  %s%s\n' "$BOLD_RED" "$RESET" "$rel" "$tag"
            printf '        %sQuery exited with code %d:%s\n' "$RED" "$rc" "$RESET"
            while IFS= read -r line; do
                printf '        %s%s%s\n' "$DIM" "$line" "$RESET"
            done < "$stderr_file"
            continue
        fi

        norm_expected="$TMP_DIR/expected.norm.csv"
        norm_actual="$TMP_DIR/actual.norm.csv"
        normalize_csv "$expected_path" "$norm_expected"
        normalize_csv "$actual_raw" "$norm_actual"

        exp_header="$(head -n 1 "$norm_expected" 2>/dev/null || true)"
        act_header="$(head -n 1 "$norm_actual" 2>/dev/null || true)"

        if [[ "$exp_header" != "$act_header" ]]; then
            ds_failed=$((ds_failed + 1))
            ensure_ds_header
            printf '  %sFAIL%s  %s%s\n' "$BOLD_RED" "$RESET" "$rel" "$tag"
            printf '        %sCSV header mismatch:%s\n' "$RED" "$RESET"
            printf '        %s- expected: %s%s\n' "$RED" "$exp_header" "$RESET"
            printf '        %s+ actual:   %s%s\n' "$GREEN" "$act_header" "$RESET"
            continue
        fi

        exp_body="$TMP_DIR/expected.body.csv"
        act_body="$TMP_DIR/actual.body.csv"
        if [[ "$is_ordered" -eq 1 ]]; then
            tail -n +2 "$norm_expected" > "$exp_body"
            tail -n +2 "$norm_actual" > "$act_body"
        else
            tail -n +2 "$norm_expected" | LC_ALL=C sort > "$exp_body"
            tail -n +2 "$norm_actual" | LC_ALL=C sort > "$act_body"
        fi

        if cmp -s "$exp_body" "$act_body"; then
            ds_passed=$((ds_passed + 1))
            if [[ "$FAILURES_ONLY" -eq 0 ]]; then
                printf '  %sPASS%s  %s%s\n' "$GREEN" "$RESET" "$rel" "$tag"
            fi
        else
            ds_failed=$((ds_failed + 1))
            ensure_ds_header
            printf '  %sFAIL%s  %s%s\n' "$BOLD_RED" "$RESET" "$rel" "$tag"
            if [[ "$is_ordered" -eq 1 ]]; then
                print_diff_snippet "$exp_body" "$act_body" "expected (ordered)" "actual (ordered)"
            else
                print_diff_snippet "$exp_body" "$act_body" "expected (sorted)" "actual (sorted)"
            fi
        fi
    done

    # Check for orphan result files (only when running unfiltered or dataset-filtered)
    if [[ "$ds_filter_match" -eq 1 && -d "$results_dir" ]]; then
        while IFS= read -r rf; do
            [[ -z "$rf" ]] && continue
            r_rel="${rf#"$results_dir/"}"
            if ! grep -Fxq "$r_rel" "$matched_results_file"; then
                ds_total=$((ds_total + 1))
                ds_failed=$((ds_failed + 1))
                ensure_ds_header
                printf '  %sFAIL%s  results/%s %s[orphan]%s\n' "$BOLD_RED" "$RESET" "$r_rel" "$DIM" "$RESET"
                printf '        %sResult file has no matching query in queries/%s\n' "$RED" "$RESET"
            fi
        done < <(find "$results_dir" -type f | LC_ALL=C sort)
    fi

    # Run negative (error) query tests
    for rel in "${error_files[@]}"; do
        ds_total=$((ds_total + 1))
        err_query_path="$errors_dir/$rel"
        actual_raw="$TMP_DIR/err_actual.out"
        stderr_file="$TMP_DIR/err_actual.stderr"

        "$QUERY_BIN" --csv --file "$(to_native_path "$err_query_path")" "$native_db" >"$actual_raw" 2>"$stderr_file"
        rc=$?

        if [[ "$rc" -eq 0 ]]; then
            ds_failed=$((ds_failed + 1))
            ensure_ds_header
            printf '  %sFAIL%s  errors/%s %s[error]%s\n' "$BOLD_RED" "$RESET" "$rel" "$DIM" "$RESET"
            printf '        %sExpected query to fail, but it succeeded%s\n' "$RED" "$RESET"
        elif [[ "$rc" -eq 101 ]] || grep -q "panicked at" "$stderr_file"; then
            ds_failed=$((ds_failed + 1))
            ensure_ds_header
            printf '  %sFAIL%s  errors/%s %s[error]%s\n' "$BOLD_RED" "$RESET" "$rel" "$DIM" "$RESET"
            printf '        %sQuery panicked (exit %d) instead of returning a clean error:%s\n' "$RED" "$rc" "$RESET"
            while IFS= read -r line; do
                printf '        %s%s%s\n' "$DIM" "$line" "$RESET"
            done < "$stderr_file"
        else
            ds_passed=$((ds_passed + 1))
            if [[ "$FAILURES_ONLY" -eq 0 ]]; then
                printf '  %sPASS%s  errors/%s %s[error]%s\n' "$GREEN" "$RESET" "$rel" "$DIM" "$RESET"
            fi
        fi
    done

    if [[ "$ds_total" -eq 0 ]]; then
        ensure_ds_header
        printf '  %s(no tests found)%s\n' "$YELLOW" "$RESET"
    fi

    DS_NAMES+=("$ds_name")
    DS_TOTAL+=("$ds_total")
    DS_PASSED+=("$ds_passed")
    DS_FAILED+=("$ds_failed")

    GRAND_TOTAL=$((GRAND_TOTAL + ds_total))
    GRAND_PASSED=$((GRAND_PASSED + ds_passed))
    GRAND_FAILED=$((GRAND_FAILED + ds_failed))
done

# Print final summary table
printf '\n%s=== Summary ===%s\n' "$BOLD" "$RESET"

if [[ "${#DS_NAMES[@]}" -eq 0 ]]; then
    printf '%sNo tests matched filter '\''%s'\''.%s\n' "$YELLOW" "$FILTER" "$RESET"
    exit 1
fi

printf '%s%-28s %8s %8s %8s   %s%s\n' "$BOLD" "Graph" "Total" "Passed" "Failed" "Status" "$RESET"
printf '%s\n' "------------------------------------------------------------------"

for i in "${!DS_NAMES[@]}"; do
    name="${DS_NAMES[$i]}/db.qm"
    tot="${DS_TOTAL[$i]}"
    pas="${DS_PASSED[$i]}"
    fai="${DS_FAILED[$i]}"

    if [[ "$fai" -eq 0 && "$tot" -gt 0 ]]; then
        status_str="${BOLD_GREEN}PASS${RESET}"
        fai_color="$DIM"
    elif [[ "$tot" -eq 0 ]]; then
        status_str="${YELLOW}EMPTY${RESET}"
        fai_color="$DIM"
    else
        status_str="${BOLD_RED}FAIL${RESET}"
        fai_color="$BOLD_RED"
    fi

    printf '%-28s %8d %s%8d%s %s%8d%s   %s\n' \
        "$name" "$tot" "$GREEN" "$pas" "$RESET" "$fai_color" "$fai" "$RESET" "$status_str"
done

printf '%s\n' "------------------------------------------------------------------"

if [[ "$GRAND_FAILED" -eq 0 && "$GRAND_TOTAL" -gt 0 ]]; then
    total_status="${BOLD_GREEN}ALL PASSED${RESET}"
    total_fai_color="$DIM"
elif [[ "$GRAND_TOTAL" -eq 0 ]]; then
    total_status="${YELLOW}NO TESTS RAN${RESET}"
    total_fai_color="$DIM"
else
    total_status="${BOLD_RED}FAILED${RESET}"
    total_fai_color="$BOLD_RED"
fi

printf '%s%-28s %8d %s%8d%s %s%8d%s   %s\n\n' \
    "$BOLD" "TOTAL" "$GRAND_TOTAL" "$BOLD_GREEN" "$GRAND_PASSED" "$RESET" "$total_fai_color" "$GRAND_FAILED" "$RESET" "$total_status"

if [[ "$KEEP_DBS" -eq 1 ]]; then
    printf '%sKept imported databases in: %s%s\n\n' "$DIM" "$(to_native_path "$DB_OUT_DIR")" "$RESET"
fi

if [[ "$GRAND_FAILED" -gt 0 || "$GRAND_TOTAL" -eq 0 ]]; then
    exit 1
fi
exit 0
