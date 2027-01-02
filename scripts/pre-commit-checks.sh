#!/usr/bin/env bash
# Heuristic checks before a commit (x86_64 only).
#
# Usage:
#   scripts/pre-commit-checks.sh            # asks which steps to run
#   scripts/pre-commit-checks.sh 1 2 4      # runs the given steps without asking
#   scripts/pre-commit-checks.sh -a         # runs all steps
#   scripts/pre-commit-checks.sh -h         # shows the steps
#
# Every step runs to the end even if a command fails; the summary lists the failures
# and the exit code is non-zero if any command failed.

set -u

cd "$(git rev-parse --show-toplevel)" || exit 1

# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------

TARGET=x86_64-unknown-none
LOADER=${LOADER:-loader/target/release/hermit-loader-x86_64-multiboot}

# Steps that run when Enter is pressed at the prompt.
DEFAULT_STEPS="1 2"

# Step 2: one clippy run per entry (added on top of the default features).
CLIPPY_FEATURES=(
	""
	"processes"
	"loadable-applications"
	"user-mode"
	# TODO: add "fork" on its own once it builds without "user-mode".
	"user-mode,fork"
	"common-os"
	"common-os,smp,fsgsbase"
	"acpi,dns,fsgsbase,pci,smp,vga,initramfs"
)

# Step 4: one in-kernel test run per entry.
KERNEL_TEST_FEATURES=(
	""
	"processes"
	"processes,smp"
	"user-mode"
	"user-mode,fork,smp"
)

# Step 6: "package|features|extra args" per entry.
APPS=(
	"hello_world|hermit/loader|"
	"thread_test|hermit/loader,hermit/processes|--smp 4"
)

# Step 7: packages built against the common-os shim in crates/hermit (built only, not run).
COMMON_OS_PACKAGES=(
	true
	false
	fork
	spawn
	pipe
	hello_world
)

STEP_NAMES=(
	""
	"Format and whitespace       (seconds)"
	"Clippy on all feature levels (minutes)"
	"Host unit tests              (cargo test --lib, hermit-macro)"
	"In-kernel unit tests in QEMU"
	"Integration tests in QEMU    (tests/*.rs)"
	"hermit-rs apps in QEMU       (hello_world, thread_test)"
	"common-os shim and examples  (build only, x86_64-unknown-hermit)"
)

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

FAILED=()

run() {
	echo -e "\n\033[1;34m\$ $*\033[0m"
	if ! "$@"; then
		echo -e "\033[1;31mFAILED: $*\033[0m"
		FAILED+=("$*")
	fi
}

print_steps() {
	for i in $(seq 1 $((${#STEP_NAMES[@]} - 1))); do
		echo "  $i) ${STEP_NAMES[$i]}"
	done
}

need_loader() {
	[[ -f $LOADER ]] && return 0
	echo "Loader not found at $LOADER."
	read -rp "Build it now (cd loader && cargo xtask build --target x86_64-multiboot --release)? [y/N] " ans
	if [[ $ans == [yY]* ]]; then
		(cd loader && cargo xtask build --target x86_64-multiboot --release) && return 0
	fi
	FAILED+=("loader missing, step skipped")
	return 1
}

# ---------------------------------------------------------------------------
# Steps
# ---------------------------------------------------------------------------

step1() {
	run cargo fmt -p hermit-kernel --check
	run git diff --check
}

step2() {
	for f in "${CLIPPY_FEATURES[@]}"; do
		run cargo clippy -q --target "$TARGET" --all-targets --features "$f" -- -D warnings
	done
	run cargo clippy -q --target "$TARGET" --no-default-features -- -D warnings
}

step3() {
	run cargo test --lib
	run cargo test --package hermit-macro
}

step4() {
	need_loader || return
	for f in "${KERNEL_TEST_FEATURES[@]}"; do
		run cargo test --lib --target "$TARGET" --features "$f" -- --bootloader_path="$LOADER"
	done
}

step5() {
	need_loader || return
	run cargo test --tests --no-fail-fast --target "$TARGET" -- --bootloader_path="$LOADER"
}

step6() {
	for app in "${APPS[@]}"; do
		IFS='|' read -r pkg features extra <<<"$app"
		# shellcheck disable=SC2086 # $extra is meant to split into several arguments
		run cargo xtask ci rs --arch x86_64 --package "$pkg" --features "$features" $extra qemu
	done
}

step7() {
	local packages=()
	for pkg in "${COMMON_OS_PACKAGES[@]}"; do
		packages+=(--package "$pkg")
	done
	run cargo build -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem \
		--target x86_64-unknown-hermit --no-default-features --features hermit/common-os \
		"${packages[@]}"
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

case "${1:-}" in
-h | --help)
	sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'
	echo
	print_steps
	exit 0
	;;
-a | --all)
	STEPS="1 2 3 4 5 6 7"
	;;
"")
	echo "Pre-commit checks:"
	print_steps
	read -rp "Steps to run (e.g. '1 2 4', 'a' = all) [$DEFAULT_STEPS]: " STEPS
	STEPS=${STEPS:-$DEFAULT_STEPS}
	[[ $STEPS == a* ]] && STEPS="1 2 3 4 5 6 7"
	;;
*)
	STEPS="$*"
	;;
esac

STEPS=${STEPS//,/ }
for s in $STEPS; do
	if ! [[ $s =~ ^[1-7]$ ]]; then
		echo "Unknown step '$s'"
		exit 2
	fi
done

START=$SECONDS
for s in $STEPS; do
	echo -e "\n\033[1;33m=== Step $s: ${STEP_NAMES[$s]}\033[0m"
	"step$s"
done

echo -e "\n\033[1m=== Summary (steps: $STEPS, $((SECONDS - START)) s)\033[0m"
if ((${#FAILED[@]} == 0)); then
	echo -e "\033[1;32mAll checks passed.\033[0m"
	exit 0
fi
for f in "${FAILED[@]}"; do
	echo -e "\033[1;31m✗ $f\033[0m"
done
exit 1
