# Build the independent toolchain from this checkout.
export MACOSX_DEPLOYMENT_TARGET ?= 11.0
export SDKROOT ?= $(shell xcrun --sdk macosx --show-sdk-path)
BUILD := ../.build/unity-mac/cmake
JOBS ?= 4

.PHONY: all tools checks cli adapter test test-native test-gpu test-ui test-app source
all: checks cli
	install -C -m 755 target/release/unity-mac target/release/foy-mac ../.build/unity-mac/bin/

tools:
	cmake -S . -B $(BUILD) -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET="$(MACOSX_DEPLOYMENT_TARGET)" \
		-DCMAKE_OSX_SYSROOT="$(SDKROOT)"
	cmake --build $(BUILD) --parallel $(JOBS) --target unity-hlslcc check check-links $(TEST_PROBES)

checks: tools
	cmake --build $(BUILD) --parallel $(JOBS) --target foy-checks

cli:
	cargo build --release --locked --target-dir target --jobs $(JOBS)

adapter:
	cargo build --quiet --release --locked --target-dir target -p foy-mac --jobs $(JOBS)

test:
	cargo fmt --all --check
	cargo test --workspace --locked --release
	cargo clippy --workspace --locked --release --all-targets -- -D warnings
	cargo test -p foy-mac --locked --release native_startup_contract -- --ignored

# Exercise real AppKit controls with an isolated home and a stand-in player.
test-ui:
	cargo test -p foy-mac --bin foy-mac --locked --release launcher::fixtures::ui:: -- --ignored

# Local Windows install and original vendor downloads only. No account or GPU.
test-app: all
	cargo test -p foy-mac --locked --release offline_ -- --ignored --nocapture

test-gpu: export UNITY_MAC_TEST_GPU = 1
test-gpu: TEST_PROBES = sampler_readback storage_readback
test-gpu: test-native

test-native: all
	UNITY_MAC_TEST_CLI="$(CURDIR)/../.build/unity-mac/bin/unity-mac" \
		cargo test -p unity-serialized --locked --release --lib tests::native:: -- --ignored

# Run in the full repository. Only committed native sources go into the kit.
source:
	sh source.sh
